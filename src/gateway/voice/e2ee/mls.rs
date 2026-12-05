// The Discord-specific OpenMLS configuration and group handling are adapted
// from Davey (MIT), with attribution in NOTICE.md.

use std::collections::{HashMap, HashSet};

use openmls::{ciphersuite::hash_ref::ProposalRef, prelude::*};
use openmls_traits::{
    OpenMlsProvider,
    crypto::OpenMlsCrypto,
    signatures::{Signer, SignerError},
};
use rind_openmls::{OpenMlsRustCrypto, RustCrypto};
use tls_codec::{Serialize as _, VLBytes};
use zeroize::Zeroizing;

use super::MAX_MEMBERS;
use crate::{
    ChannelId, UserId,
    gateway::voice::{VoiceError, VoiceResult},
};

const SUITE: Ciphersuite = Ciphersuite::MLS_128_DHKEMP256_AES128GCM_SHA256_P256;
const SIGNATURE: SignatureScheme = SignatureScheme::ECDSA_SECP256R1_SHA256;

struct SigningKey(Zeroizing<Vec<u8>>);

impl Signer for SigningKey {
    fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, SignerError> {
        RustCrypto::default()
            .sign(SIGNATURE, payload, &self.0)
            .map_err(|_| SignerError::SigningError)
    }

    fn signature_scheme(&self) -> SignatureScheme {
        SIGNATURE
    }
}

pub(super) struct Group {
    provider: OpenMlsRustCrypto,
    signer: SigningKey,
    identity: CredentialWithKey,
    id: GroupId,
    external: Option<ExternalSender>,
    group: Option<MlsGroup>,
    own_commit: Option<Vec<u8>>,
}

impl Group {
    pub(super) fn new(channel: ChannelId, user: UserId) -> VoiceResult<Self> {
        let provider = OpenMlsRustCrypto::default();
        let (private, public) = provider
            .crypto()
            .signature_key_gen(SIGNATURE)
            .map_err(encryption)?;
        Ok(Self {
            provider,
            signer: SigningKey(Zeroizing::new(private)),
            identity: CredentialWithKey {
                credential: BasicCredential::new(user.get().to_be_bytes().to_vec()).into(),
                signature_key: public.into(),
            },
            id: GroupId::from_slice(&channel.get().to_be_bytes()),
            external: None,
            group: None,
            own_commit: None,
        })
    }

    fn create_group(&mut self) -> VoiceResult<()> {
        let Some(sender) = self.external.as_ref() else {
            return Ok(());
        };
        let extensions = Extensions::single(Extension::ExternalSenders(vec![sender.clone()]))
            .map_err(encryption)?;
        let config = MlsGroupCreateConfig::builder()
            .with_group_context_extensions(extensions)
            .ciphersuite(SUITE)
            .capabilities(capabilities())
            .use_ratchet_tree_extension(true)
            .wire_format_policy(PURE_PLAINTEXT_WIRE_FORMAT_POLICY)
            .build();
        self.group = Some(
            MlsGroup::new_with_group_id(
                &self.provider,
                &self.signer,
                &config,
                self.id.clone(),
                self.identity.clone(),
            )
            .map_err(encryption)?,
        );
        Ok(())
    }

    pub(super) fn reset(&mut self) -> VoiceResult<Vec<u8>> {
        self.group = None;
        self.own_commit = None;
        self.provider = OpenMlsRustCrypto::default();
        self.create_group()?;
        // Discord requires the maximum possible KeyPackage lifetime.
        let lifetime = Lifetime::init(0, u64::MAX);
        KeyPackage::builder()
            .key_package_extensions(Extensions::empty())
            .leaf_node_capabilities(capabilities())
            .key_package_lifetime(lifetime)
            .build(SUITE, &self.provider, &self.signer, self.identity.clone())
            .map_err(encryption)?
            .key_package()
            .tls_serialize_detached()
            .map_err(encryption)
    }

    pub(super) fn external_sender(&mut self, bytes: &[u8]) -> VoiceResult<()> {
        let sender = ExternalSender::tls_deserialize_exact_bytes(bytes).map_err(invalid)?;
        if self.external.as_ref() == Some(&sender) {
            return Ok(());
        }
        if self.active().is_some() {
            return Err(VoiceError::InvalidPayload);
        }
        if let Some(mut group) = self.group.take() {
            group.delete(self.provider.storage()).map_err(encryption)?;
        }
        self.external = Some(sender);
        self.own_commit = None;
        self.create_group()
    }

    pub(super) fn proposals(
        &mut self,
        bytes: &[u8],
        recognized: impl Fn(UserId) -> bool,
    ) -> VoiceResult<Option<Vec<u8>>> {
        let Some((&operation, messages)) = bytes.split_first() else {
            return Err(VoiceError::InvalidPayload);
        };
        if !matches!(operation, 0 | 1) {
            return Err(VoiceError::InvalidPayload);
        }
        let Some(group) = &mut self.group else {
            return Ok(None);
        };
        let messages = VLBytes::tls_deserialize_exact_bytes(messages).map_err(invalid)?;
        let mut remaining = messages.as_slice();
        let mut count = group.pending_proposals().count();
        while !remaining.is_empty() {
            if operation == 0 {
                let (message, next) =
                    MlsMessageIn::tls_deserialize_bytes(remaining).map_err(invalid)?;
                remaining = next;
                let protocol = message.try_into_protocol_message().map_err(invalid)?;
                let ProtocolMessage::PublicMessage(public) = &protocol else {
                    return Err(VoiceError::InvalidPayload);
                };
                if public.content_type() != ContentType::Proposal
                    || public.epoch() != group.epoch()
                    || !matches!(public.sender(), Sender::External(_))
                {
                    return Err(VoiceError::InvalidPayload);
                }
                let processed = group
                    .process_message(&self.provider, protocol)
                    .map_err(encryption)?;
                let ProcessedMessageContent::ProposalMessage(proposal) = processed.into_content()
                else {
                    return Err(VoiceError::InvalidPayload);
                };
                match proposal.proposal() {
                    Proposal::Add(add)
                        if recognized(user_id(add.key_package().leaf_node().credential())?) => {}
                    Proposal::Remove(_) => {}
                    _ => return Err(VoiceError::InvalidPayload),
                }
                count += 1;
                if count > MAX_MEMBERS {
                    return Err(VoiceError::InvalidPayload);
                }
                group
                    .store_pending_proposal(self.provider.storage(), *proposal)
                    .map_err(encryption)?;
            } else {
                let (reference, next) =
                    ProposalRef::tls_deserialize_bytes(remaining).map_err(invalid)?;
                remaining = next;
                group
                    .remove_pending_proposal(self.provider.storage(), &reference)
                    .map_err(invalid)?;
            }
        }
        group
            .clear_pending_commit(self.provider.storage())
            .map_err(encryption)?;
        self.own_commit = None;
        if group.pending_proposals().next().is_none() {
            return Ok(None);
        }
        validate_roster(group, group.pending_proposals())?;

        let (commit, welcome, _) = group
            .commit_to_pending_proposals(&self.provider, &self.signer)
            .map_err(encryption)?;
        let mut message = commit.tls_serialize_detached().map_err(encryption)?;
        self.own_commit = Some(message.clone());
        if let Some(welcome) = welcome {
            let MlsMessageBodyOut::Welcome(welcome) = welcome.body() else {
                return Err(VoiceError::Encryption);
            };
            welcome.tls_serialize(&mut message).map_err(encryption)?;
        }
        Ok(Some(message))
    }

    pub(super) fn commit(&mut self, bytes: &[u8]) -> VoiceResult<bool> {
        let Some(group) = &mut self.group else {
            return Ok(false);
        };
        let is_own = self.own_commit.as_deref() == Some(bytes);
        if group.epoch().as_u64() == 0 && self.own_commit.is_none() {
            return Ok(false);
        }
        let message = MlsMessageIn::tls_deserialize_exact_bytes(bytes)
            .map_err(invalid)?
            .try_into_protocol_message()
            .map_err(invalid)?;
        let ProtocolMessage::PublicMessage(public) = &message else {
            return Err(VoiceError::InvalidPayload);
        };
        if public.content_type() != ContentType::Commit
            || public.epoch() != group.epoch()
            || public.group_id() != &self.id
            || (group.epoch().as_u64() == 0 && !is_own)
        {
            return Err(VoiceError::InvalidPayload);
        }
        let Sender::Member(committer) = *public.sender() else {
            return Err(VoiceError::InvalidPayload);
        };
        if is_own {
            let staged = group.pending_commit().ok_or(VoiceError::InvalidPayload)?;
            validate_commit(group, staged, committer)?;
            group
                .merge_pending_commit(&self.provider)
                .map_err(encryption)?;
        } else {
            let processed = group
                .process_message(&self.provider, message)
                .map_err(encryption)?;
            let ProcessedMessageContent::StagedCommitMessage(staged) = processed.into_content()
            else {
                return Err(VoiceError::InvalidPayload);
            };
            validate_commit(group, &staged, committer)?;
            group
                .merge_staged_commit(&self.provider, *staged)
                .map_err(encryption)?;
        }
        self.own_commit = None;
        Ok(true)
    }

    pub(super) fn welcome(
        &mut self,
        bytes: &[u8],
        recognized: impl Fn(UserId) -> bool,
    ) -> VoiceResult<()> {
        if self.active().is_some() {
            return Err(VoiceError::InvalidPayload);
        }
        let expected_sender = self.external.as_ref().ok_or(VoiceError::InvalidPayload)?;
        let config = MlsGroupJoinConfig::builder()
            .wire_format_policy(PURE_PLAINTEXT_WIRE_FORMAT_POLICY)
            .use_ratchet_tree_extension(true)
            .build();
        let welcome = Welcome::tls_deserialize_exact_bytes(bytes).map_err(invalid)?;
        let staged = StagedWelcome::build_from_welcome(&self.provider, &config, welcome)
            .map_err(encryption)?
            .replace_old_group()
            .build()
            .map_err(encryption)?;
        let context = staged.group_context();
        let extensions = context.extensions();
        if context.group_id() != &self.id
            || context.ciphersuite() != SUITE
            || extensions.iter().count() != 1
            || extensions.external_senders().map(Vec::as_slice)
                != Some(std::slice::from_ref(expected_sender))
        {
            return Err(VoiceError::InvalidPayload);
        }
        let mut members = HashSet::new();
        for member in staged.members() {
            let user = user_id(&member.credential)?;
            if members.len() >= MAX_MEMBERS || !recognized(user) || !members.insert(user) {
                return Err(VoiceError::InvalidPayload);
            }
        }
        if let Some(mut pending) = self.group.take() {
            pending
                .delete(self.provider.storage())
                .map_err(encryption)?;
        }
        self.group = Some(staged.into_group(&self.provider).map_err(encryption)?);
        self.own_commit = None;
        Ok(())
    }

    pub(super) fn active(&self) -> Option<&MlsGroup> {
        self.group
            .as_ref()
            .filter(|group| group.is_active() && group.epoch().as_u64() > 0)
    }

    pub(super) fn sender_secret(&self, user: UserId) -> VoiceResult<Zeroizing<Vec<u8>>> {
        self.active()
            .ok_or(VoiceError::Encryption)?
            .export_secret(
                self.provider.crypto(),
                "Discord Secure Frames v0",
                &user.get().to_le_bytes(),
                16,
            )
            .map(Zeroizing::new)
            .map_err(encryption)
    }
}

fn validate_roster<'a>(
    group: &MlsGroup,
    proposals: impl Iterator<Item = &'a QueuedProposal>,
) -> VoiceResult<()> {
    let mut retained: HashMap<_, _> = group
        .members()
        .map(|member| Ok((member.index, user_id(&member.credential)?)))
        .collect::<VoiceResult<_>>()?;
    let mut additions = Vec::new();
    for proposal in proposals {
        match proposal.proposal() {
            Proposal::Add(add) => {
                additions.push(user_id(add.key_package().leaf_node().credential())?)
            }
            Proposal::Remove(remove) if retained.remove(&remove.removed()).is_some() => {}
            _ => return Err(VoiceError::InvalidPayload),
        }
    }
    if retained.len() + additions.len() > MAX_MEMBERS {
        return Err(VoiceError::InvalidPayload);
    }
    let mut users = HashSet::new();
    for user in retained.into_values().chain(additions) {
        if !users.insert(user) {
            return Err(VoiceError::InvalidPayload);
        }
    }
    Ok(())
}

fn validate_commit(
    group: &MlsGroup,
    commit: &StagedCommit,
    committer: LeafNodeIndex,
) -> VoiceResult<()> {
    let mut references: HashSet<_> = group
        .pending_proposals()
        .map(QueuedProposal::proposal_reference_ref)
        .collect();
    if references.is_empty() {
        return Err(VoiceError::InvalidPayload);
    }
    for queued in commit.queued_proposals() {
        if queued.proposal_or_ref_type() != ProposalOrRefType::Reference
            || !references.remove(queued.proposal_reference_ref())
        {
            return Err(VoiceError::InvalidPayload);
        }
    }
    if !references.is_empty() {
        return Err(VoiceError::InvalidPayload);
    }
    if let Some(path) = commit.update_path_leaf_node() {
        let member = group
            .members()
            .find(|member| member.index == committer)
            .ok_or(VoiceError::InvalidPayload)?;
        if path.credential() != &member.credential
            || path.signature_key().as_slice() != member.signature_key
        {
            return Err(VoiceError::InvalidPayload);
        }
    }
    validate_roster(group, commit.queued_proposals())
}

fn capabilities() -> Capabilities {
    Capabilities::builder()
        .versions(vec![ProtocolVersion::Mls10])
        .ciphersuites(vec![SUITE])
        .extensions(vec![])
        .proposals(vec![])
        .credentials(vec![CredentialType::Basic])
        .build()
}

pub(super) fn user_id(credential: &Credential) -> VoiceResult<UserId> {
    if credential.credential_type() != CredentialType::Basic {
        return Err(VoiceError::InvalidPayload);
    }
    let bytes = credential
        .serialized_content()
        .try_into()
        .map_err(invalid)?;
    UserId::new(u64::from_be_bytes(bytes)).map_err(invalid)
}

fn invalid(_: impl Sized) -> VoiceError {
    VoiceError::InvalidPayload
}

fn encryption(_: impl Sized) -> VoiceError {
    VoiceError::Encryption
}

#[cfg(test)]
pub(in crate::gateway::voice) fn test_add(
    channel: ChannelId,
    package: &[u8],
) -> (Vec<u8>, Vec<u8>) {
    let sender = Group::new(channel, UserId::new(99).unwrap()).unwrap();
    let external = ExternalSender::new(
        sender.identity.signature_key.clone(),
        sender.identity.credential,
    );
    let package = KeyPackageIn::tls_deserialize_exact_bytes(package)
        .unwrap()
        .validate(sender.provider.crypto(), ProtocolVersion::Mls10)
        .unwrap();
    let proposal = ExternalProposal::new_add::<OpenMlsRustCrypto>(
        package,
        sender.id,
        GroupEpoch::from(0),
        &sender.signer,
        SenderExtensionIndex::new(0),
    )
    .unwrap()
    .tls_serialize_detached()
    .unwrap();
    let mut append = vec![0];
    VLBytes::from(proposal).tls_serialize(&mut append).unwrap();
    (external.tls_serialize_detached().unwrap(), append)
}

#[cfg(test)]
pub(in crate::gateway::voice) fn test_initial_group(
    channel: ChannelId,
    peer: UserId,
) -> (Vec<u8>, Vec<u8>) {
    let key_package = Group::new(channel, peer).unwrap().reset().unwrap();
    test_add(channel, &key_package)
}
