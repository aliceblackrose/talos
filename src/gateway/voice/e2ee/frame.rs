use std::time::{Duration, Instant};

use aes::Aes128;
use aes_gcm::{
    AesGcm,
    aead::{
        Aead, KeyInit,
        consts::{U8, U12},
    },
};
use openmls_traits::{crypto::OpenMlsCrypto, types::HashType};
use rind_openmls::RustCrypto;
use zeroize::Zeroizing;

use super::{SILENCE, VoiceError, VoiceResult};

type Cipher = AesGcm<Aes128, U12, U8>;

const MARKER: [u8; 2] = [0xfa, 0xfa];
const TAG_BYTES: usize = 8;
const SUPPLEMENT: usize = TAG_BYTES + 1 + MARKER.len();
const GENERATION_BITS: u32 = 24;
const GENERATION_MASK: u64 = (1 << GENERATION_BITS) - 1;
const REPLAY_WINDOW: u64 = u128::BITS as u64;
const MAX_GENERATION_ADVANCE: u32 = 250;
const MAX_FRAMES_PER_SECOND: u64 = 400;
const OVERLAP: Duration = Duration::from_secs(10);

#[derive(Clone)]
struct Ratchet {
    secret: Zeroizing<Vec<u8>>,
    next: u64,
    keys: [Option<(u32, Box<Cipher>)>; 2],
}

impl Ratchet {
    fn new(secret: Zeroizing<Vec<u8>>) -> Self {
        Self {
            secret,
            next: 0,
            keys: [None, None],
        }
    }

    fn advance(&mut self, generation: u32) -> VoiceResult<()> {
        let generation = u64::from(generation);
        if generation < self.next || generation - self.next > u64::from(MAX_GENERATION_ADVANCE) {
            return Err(VoiceError::Encryption);
        }
        while self.next <= generation {
            let index = u32::try_from(self.next).map_err(|_| VoiceError::NonceExhausted)?;
            let secret = tree_secret(&self.secret, b"MLS 1.0 secret", index, 32)?;
            // Only the current and immediately preceding generations can
            // contain nonces in the reordering window.
            if self.next + 1 >= generation {
                let key = tree_secret(&self.secret, b"MLS 1.0 key", index, 16)?;
                let cipher =
                    Cipher::new_from_slice(&key[..16]).map_err(|_| VoiceError::Encryption)?;
                self.keys[1] = self.keys[0].take();
                self.keys[0] = Some((index, Box::new(cipher)));
            }
            self.secret = Zeroizing::new(secret.to_vec());
            self.next += 1;
        }
        Ok(())
    }

    fn cipher(&self, generation: u32) -> Option<&Cipher> {
        self.keys
            .iter()
            .flatten()
            .find_map(|(index, cipher)| (*index == generation).then_some(cipher.as_ref()))
    }
}

// MLS ExpandWithLabel uses HKDF-Expand. Both output sizes fit in its first
// HMAC-SHA256 block. DAVE starts the ratchet from a 16-byte exporter secret.
fn tree_secret(
    secret: &[u8],
    label: &[u8],
    generation: u32,
    len: u8,
) -> VoiceResult<Zeroizing<Vec<u8>>> {
    let info = [
        [0, len, label.len() as u8].as_slice(),
        label,
        &[4],
        &generation.to_be_bytes(),
        &[1],
    ]
    .concat();
    let mac = RustCrypto::default()
        .hmac(HashType::Sha2_256, secret, &info)
        .map_err(|_| VoiceError::Encryption)?;
    Ok(Zeroizing::new(mac.as_slice().to_vec()))
}

pub(super) struct Encoder {
    ratchet: Ratchet,
    nonce: u64,
}

impl Encoder {
    pub(super) fn new(secret: Zeroizing<Vec<u8>>) -> Self {
        Self {
            ratchet: Ratchet::new(secret),
            nonce: 0,
        }
    }

    pub(super) fn encrypt(&mut self, opus: &[u8]) -> VoiceResult<Vec<u8>> {
        self.nonce = self
            .nonce
            .checked_add(1)
            .ok_or(VoiceError::NonceExhausted)?;
        let generation =
            u32::try_from(self.nonce >> GENERATION_BITS).map_err(|_| VoiceError::NonceExhausted)?;
        if self.ratchet.cipher(generation).is_none() {
            self.ratchet.advance(generation)?;
            self.ratchet.keys[1] = None;
        }
        let counter = self.nonce as u32;
        let cipher = self
            .ratchet
            .cipher(generation)
            .ok_or(VoiceError::Encryption)?;
        let mut result = cipher
            .encrypt((&nonce(counter)).into(), opus)
            .map_err(|_| VoiceError::Encryption)?;
        let count = write_leb128(counter, &mut result);
        result.push((SUPPLEMENT + count) as u8);
        result.extend_from_slice(&MARKER);
        Ok(result)
    }
}

pub(super) struct Decoder {
    current: ReceiveEpoch,
    previous: Option<(Instant, ReceiveEpoch)>,
}

impl Decoder {
    pub(super) fn new(secret: Zeroizing<Vec<u8>>) -> Self {
        Self {
            current: ReceiveEpoch::new(secret),
            previous: None,
        }
    }

    pub(super) fn transition(&mut self, secret: Zeroizing<Vec<u8>>) {
        let previous = std::mem::replace(&mut self.current, ReceiveEpoch::new(secret));
        self.previous = Some((Instant::now() + OVERLAP, previous));
    }

    pub(super) fn decrypt(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
        if packet == SILENCE {
            return Some(packet.to_vec());
        }
        let (counter, ciphertext) = parse(packet)?;
        let now = Instant::now();
        if self
            .previous
            .as_ref()
            .is_some_and(|(until, _)| *until <= now)
        {
            self.previous = None;
        }
        self.current
            .decrypt(counter, ciphertext, now)
            .or_else(|| self.previous.as_mut()?.1.decrypt(counter, ciphertext, now))
    }
}

struct ReceiveEpoch {
    ratchet: Ratchet,
    since: Instant,
    newest: u64,
    used: u128,
}

impl ReceiveEpoch {
    fn new(secret: Zeroizing<Vec<u8>>) -> Self {
        Self {
            ratchet: Ratchet::new(secret),
            since: Instant::now(),
            newest: 0,
            used: 0,
        }
    }

    fn decrypt(&mut self, counter: u32, ciphertext: &[u8], now: Instant) -> Option<Vec<u8>> {
        let expanded = expand_counter(self.newest, counter)?;
        let offset = self.newest.saturating_sub(expanded);
        if expanded <= self.newest && (offset >= REPLAY_WINDOW || self.used & (1 << offset) != 0) {
            return None;
        }
        let generation = u32::try_from(expanded >> GENERATION_BITS).ok()?;
        let iv = nonce(counter);
        let plaintext = if let Some(cipher) = self.ratchet.cipher(generation) {
            cipher.decrypt((&iv).into(), ciphertext).ok()?
        } else {
            let frames = now
                .saturating_duration_since(self.since)
                .as_secs()
                .saturating_mul(MAX_FRAMES_PER_SECOND);
            let max_generation = (frames >> GENERATION_BITS) + 1;
            if u64::from(generation) > max_generation {
                return None;
            }
            // An unauthenticated packet must never advance and erase receive keys.
            let mut candidate = self.ratchet.clone();
            candidate.advance(generation).ok()?;
            let plaintext = candidate
                .cipher(generation)?
                .decrypt((&iv).into(), ciphertext)
                .ok()?;
            self.ratchet = candidate;
            plaintext
        };
        if expanded > self.newest {
            let advance = expanded - self.newest;
            self.used = if advance < REPLAY_WINDOW {
                self.used << advance
            } else {
                0
            };
            self.newest = expanded;
            if self.newest & GENERATION_MASK >= REPLAY_WINDOW - 1 {
                self.ratchet.keys[1] = None;
            }
        }
        self.used |= 1 << offset;
        Some(plaintext)
    }
}

fn expand_counter(previous: u64, counter: u32) -> Option<u64> {
    const EPOCH: u64 = 1 << 32;
    let candidate = (previous & !(EPOCH - 1)) | u64::from(counter);
    if candidate.saturating_add(EPOCH / 2) < previous {
        candidate.checked_add(EPOCH)
    } else if candidate > previous.saturating_add(EPOCH / 2) {
        candidate.checked_sub(EPOCH)
    } else {
        Some(candidate)
    }
}

fn nonce(counter: u32) -> [u8; 12] {
    let mut nonce = [0; 12];
    nonce[8..].copy_from_slice(&counter.to_le_bytes());
    nonce
}

fn parse(packet: &[u8]) -> Option<(u32, &[u8])> {
    let [body @ .., size, 0xfa, 0xfa] = packet else {
        return None;
    };
    let size = usize::from(*size);
    if !(SUPPLEMENT + 1..=SUPPLEMENT + 5).contains(&size) || packet.len() <= size {
        return None;
    }
    let end = packet.len() - size + TAG_BYTES;
    let counter = read_leb128(&body[end..])?;
    Some((counter, &body[..end]))
}

fn write_leb128(mut value: u32, bytes: &mut Vec<u8>) -> usize {
    let start = bytes.len();
    while value >= 128 {
        bytes.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
    bytes.len() - start
}

fn read_leb128(bytes: &[u8]) -> Option<u32> {
    let (&last, prefix) = bytes.split_last()?;
    if last >= 128 || (prefix.len() == 4 && last > 15) || (!prefix.is_empty() && last == 0) {
        return None;
    }
    let mut value = u32::from(last) << (7 * prefix.len());
    for (index, byte) in prefix.iter().copied().enumerate() {
        if byte & 0x80 == 0 {
            return None;
        }
        value |= u32::from(byte & 0x7f) << (7 * index);
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_frame_matches_dave_wire_vector_and_rejects_replays() {
        let secret = Zeroizing::new((0..16).collect::<Vec<u8>>());
        let opus = [0xf8, 0x34, 0x08, 0x15];
        // Independent fixture calculated with HMAC-SHA256 and AES128-GCM,
        // then truncated and framed according to the DAVE wire specification.
        let frame = [
            0x23, 0xea, 0x0b, 0xf6, 0x35, 0xd9, 0x87, 0x48, 0xf5, 0xf4, 0x55, 0xa7, 0x01, 0x0c,
            0xfa, 0xfa,
        ];
        let mut encoder = Encoder::new(secret.clone());
        let mut decoder = Decoder::new(secret);
        assert_eq!(encoder.encrypt(&opus).unwrap(), frame);
        let mut tampered = frame;
        tampered[1] ^= 1;
        assert!(decoder.decrypt(&tampered).is_none());
        assert_eq!(decoder.decrypt(&frame).unwrap(), opus);
        assert!(decoder.decrypt(&frame).is_none());
    }

    #[test]
    fn decoder_preserves_keys_at_generation_and_truncated_counter_boundaries() {
        let secret = Zeroizing::new(vec![11; 16]);
        let mut encoder = Encoder::new(secret.clone());
        let mut decoder = Decoder::new(secret);
        for generation in [0, 128, 255] {
            encoder.ratchet.advance(generation).unwrap();
            decoder.current.ratchet.advance(generation).unwrap();
        }
        encoder.nonce = u64::from(u32::MAX) - 1;
        decoder.current.newest = encoder.nonce;
        // Match the time bound at the end of a long-running epoch.
        let later = decoder.current.since + Duration::from_secs((1 << 32) / MAX_FRAMES_PER_SECOND);
        let before = encoder.encrypt(b"before").unwrap();
        let wrapped = encoder.encrypt(b"wrapped").unwrap();
        let (counter, ciphertext) = parse(&wrapped).unwrap();
        assert_eq!(
            decoder.current.decrypt(counter, ciphertext, later).unwrap(),
            b"wrapped"
        );
        let (counter, ciphertext) = parse(&before).unwrap();
        assert_eq!(
            decoder.current.decrypt(counter, ciphertext, later).unwrap(),
            b"before"
        );
        assert!(
            decoder
                .current
                .decrypt(counter, ciphertext, later)
                .is_none()
        );
    }
}
