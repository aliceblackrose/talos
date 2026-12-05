mod frame;
mod mls;

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::{VoiceConnectionInfo, VoiceError, VoiceResult, wire::Outgoing};
use crate::UserId;

use frame::{Decoder, Encoder};
#[cfg(test)]
pub(super) use mls::test_initial_group;
use mls::{Group, user_id};

pub(super) const DAVE_VERSION: u16 = 1;
pub(super) const SILENCE: [u8; 3] = [0xf8, 0xff, 0xfe];
const MAX_MEMBERS: usize = 512;
const MAX_TRANSITIONS: usize = 16;

pub(super) struct Encryption {
    group: Group,
    user: UserId,
    local: Option<Encoder>,
    members: HashMap<UserId, Option<Decoder>>,
    pending: HashMap<u16, (u64, Encoder)>,
    authenticator: Zeroizing<Vec<u8>>,
    generation: u64,
    applied: u64,
}

impl Encryption {
    pub(super) fn new(info: &VoiceConnectionInfo) -> VoiceResult<Self> {
        Ok(Self {
            group: Group::new(info.channel, info.user)?,
            user: info.user,
            local: None,
            members: HashMap::new(),
            pending: HashMap::new(),
            authenticator: Zeroizing::new(Vec::new()),
            generation: 0,
            applied: 0,
        })
    }

    pub(super) fn initialize(&mut self, version: u16) -> VoiceResult<Outgoing> {
        check_version(version)?;
        self.pending.clear();
        Ok(Outgoing::Binary(26, self.group.reset()?))
    }

    fn clear_media(&mut self) {
        self.local = None;
        self.pending.clear();
        for decoder in self.members.values_mut() {
            *decoder = None;
        }
    }

    pub(super) fn add(&mut self, user: UserId) -> VoiceResult<()> {
        if user == self.user || self.members.contains_key(&user) {
            return Ok(());
        }
        if self.members.len() >= MAX_MEMBERS - 1 {
            return Err(VoiceError::InvalidPayload);
        }
        self.members.insert(user, None);
        Ok(())
    }

    pub(super) fn remove(&mut self, user: UserId) {
        self.members.remove(&user);
    }

    pub(super) fn audio_ready(&self) -> bool {
        self.local.is_some()
    }

    pub(super) fn encrypt(&mut self, audio: &[u8]) -> VoiceResult<Vec<u8>> {
        self.local
            .as_mut()
            .ok_or(VoiceError::Encryption)?
            .encrypt(audio)
    }

    pub(super) fn decrypt(&mut self, user: UserId, audio: &[u8]) -> Option<Vec<u8>> {
        self.members.get_mut(&user)?.as_mut()?.decrypt(audio)
    }

    pub(super) fn json(&mut self, op: u8, data: Value) -> VoiceResult<Option<Outgoing>> {
        match op {
            21 => {
                #[derive(Deserialize)]
                struct Prepare {
                    transition_id: u16,
                    protocol_version: u16,
                }
                let prepare: Prepare = super::decode(data)?;
                check_version(prepare.protocol_version)?;
                if prepare.transition_id == 0 && self.group.active().is_none() {
                    self.clear_media();
                    return Ok(None);
                }
                self.prepare(prepare.transition_id)
            }
            22 => {
                #[derive(Deserialize)]
                struct Execute {
                    transition_id: u16,
                }
                let execute: Execute = super::decode(data)?;
                if let Some((generation, encoder)) = self.pending.remove(&execute.transition_id) {
                    self.apply(generation, encoder);
                }
                Ok(None)
            }
            24 => {
                #[derive(Deserialize)]
                struct Epoch {
                    epoch: u64,
                    protocol_version: u16,
                }
                let epoch: Epoch = super::decode(data)?;
                check_version(epoch.protocol_version)?;
                match epoch.epoch {
                    0 => Err(VoiceError::InvalidPayload),
                    1 => self.initialize(epoch.protocol_version).map(Some),
                    _ => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    pub(super) fn binary(&mut self, op: u8, data: &[u8]) -> VoiceResult<Vec<Outgoing>> {
        let recognized = |user| user == self.user || self.members.contains_key(&user);
        match op {
            25 => {
                self.group.external_sender(data)?;
                Ok(Vec::new())
            }
            27 => Ok(self
                .group
                .proposals(data, recognized)?
                .into_iter()
                .map(|commit| Outgoing::Binary(28, commit))
                .collect()),
            29 | 30 => {
                let [high, low, body @ ..] = data else {
                    return Err(VoiceError::InvalidPayload);
                };
                if body.is_empty() {
                    return Err(VoiceError::InvalidPayload);
                }
                let transition = u16::from_be_bytes([*high, *low]);
                let result = if op == 29 {
                    self.group.commit(body)
                } else {
                    self.group.welcome(body, recognized).map(|()| true)
                };
                match result {
                    Ok(true) => Ok(self.prepare(transition)?.into_iter().collect()),
                    Ok(false) => Ok(Vec::new()),
                    Err(_) => {
                        self.clear_media();
                        let package = self.initialize(DAVE_VERSION)?;
                        Ok(vec![
                            Outgoing::Json(31, json!({"transition_id":transition})),
                            package,
                        ])
                    }
                }
            }
            _ => Ok(Vec::new()),
        }
    }

    fn prepare(&mut self, transition: u16) -> VoiceResult<Option<Outgoing>> {
        let group = self.group.active().ok_or(VoiceError::Encryption)?;
        let authenticator = Zeroizing::new(group.epoch_authenticator().as_slice().to_vec());
        if authenticator.is_empty() {
            return Err(VoiceError::Encryption);
        }
        let new_epoch = authenticator != self.authenticator;
        if let Some((generation, _)) = self.pending.get(&transition) {
            return if !new_epoch && *generation == self.generation {
                Ok(Some(Self::ready(transition)))
            } else {
                Err(VoiceError::InvalidPayload)
            };
        }
        if !new_epoch && self.applied == self.generation {
            return if self.local.is_none() {
                Err(VoiceError::Encryption)
            } else {
                Ok((transition != 0).then(|| Self::ready(transition)))
            };
        }
        if transition != 0 && self.pending.len() >= MAX_TRANSITIONS {
            return Err(VoiceError::InvalidPayload);
        }
        if new_epoch {
            let roster: HashSet<_> = group
                .members()
                .map(|member| user_id(&member.credential))
                .collect::<VoiceResult<_>>()?;
            for (user, decoder) in &mut self.members {
                if roster.contains(user) {
                    let secret = self.group.sender_secret(*user)?;
                    if let Some(decoder) = decoder {
                        decoder.transition(secret);
                    } else {
                        *decoder = Some(Decoder::new(secret));
                    }
                } else {
                    *decoder = None;
                }
            }
            self.authenticator = authenticator;
            self.generation = self
                .generation
                .checked_add(1)
                .ok_or(VoiceError::Encryption)?;
        }
        let encoder = Encoder::new(self.group.sender_secret(self.user)?);
        if transition == 0 {
            self.apply(self.generation, encoder);
            Ok(None)
        } else {
            self.pending.insert(transition, (self.generation, encoder));
            Ok(Some(Self::ready(transition)))
        }
    }

    fn ready(transition: u16) -> Outgoing {
        Outgoing::Json(23, json!({"transition_id":transition}))
    }

    fn apply(&mut self, generation: u64, encoder: Encoder) {
        // Installing the same ratchet twice would reset its media nonce.
        if generation > self.applied {
            self.local = Some(encoder);
            self.applied = generation;
            self.pending.retain(|_, (pending, _)| *pending > generation);
        }
    }
}

fn check_version(version: u16) -> VoiceResult<()> {
    if version == DAVE_VERSION {
        Ok(())
    } else {
        Err(VoiceError::UnsupportedDave(version))
    }
}

#[test]
fn repeated_transition_keeps_dave_nonces_and_frames_decrypt() {
    let info = super::tests::info();
    let mut encryption = Encryption::new(&info).unwrap();
    let peer = UserId::new(72).unwrap();
    let pending = UserId::new(73).unwrap();
    encryption.add(peer).unwrap();
    encryption.add(pending).unwrap();
    encryption.initialize(DAVE_VERSION).unwrap();
    let mut peer_group = Group::new(info.channel, peer).unwrap();
    let package = peer_group.reset().unwrap();
    let (sender, proposal) = mls::test_add(info.channel, &package);
    peer_group.external_sender(&sender).unwrap();
    encryption.binary(25, &sender).unwrap();
    let mut reply = encryption.binary(27, &proposal).unwrap();
    let Some(Outgoing::Binary(28, commit_welcome)) = reply.pop() else {
        panic!("expected an MLS Commit and Welcome");
    };
    let commit = super::tests::commit_part(&commit_welcome);
    peer_group
        .welcome(&commit_welcome[commit.len()..], |user| {
            user == info.user || user == peer
        })
        .unwrap();
    let announce = [[0, 5].as_slice(), commit].concat();
    assert!(matches!(
        encryption.binary(29, &announce).unwrap().as_slice(),
        [Outgoing::Json(23, _)]
    ));
    assert!(!encryption.audio_ready());
    assert!(matches!(
        encryption
            .json(21, json!({"transition_id":6,"protocol_version":1}))
            .unwrap(),
        Some(Outgoing::Json(23, _))
    ));
    encryption.json(22, json!({"transition_id":5})).unwrap();
    assert!(encryption.audio_ready());
    assert!(encryption.decrypt(peer, &SILENCE).is_some());
    assert!(encryption.decrypt(pending, &SILENCE).is_none());

    let mut decoder = Decoder::new(peer_group.sender_secret(info.user).unwrap());
    let opus = [0xf8, 52, 8, 21];
    let first = encryption.encrypt(&opus).unwrap();
    assert_eq!(decoder.decrypt(&first).unwrap(), opus);

    let mut peer_encoder = Encoder::new(peer_group.sender_secret(peer).unwrap());
    let received = peer_encoder.encrypt(&opus).unwrap();
    assert!(encryption.decrypt(pending, &received).is_none());
    assert_eq!(encryption.decrypt(peer, &received).unwrap(), opus);
    assert!(encryption.decrypt(peer, &received).is_none());

    encryption.json(22, json!({"transition_id":6})).unwrap();
    encryption
        .json(21, json!({"transition_id":0,"protocol_version":1}))
        .unwrap();
    let second = encryption.encrypt(&opus).unwrap();
    assert_ne!(first, second);
    assert_eq!(decoder.decrypt(&second).unwrap(), opus);

    let fresh = encryption
        .json(24, json!({"epoch":1,"protocol_version":1}))
        .unwrap();
    assert!(matches!(fresh, Some(Outgoing::Binary(26, _))));
    encryption
        .json(21, json!({"transition_id":0,"protocol_version":1}))
        .unwrap();
    assert!(!encryption.audio_ready());
}
