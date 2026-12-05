use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::{Duration, Instant},
};

use aes_gcm::{
    Aes256Gcm,
    aead::{Aead, KeyInit, Payload},
};
use async_net::UdpSocket;
use chacha20poly1305::XChaCha20Poly1305;
use serde::Deserialize;
use zeroize::Zeroizing;

use super::{VoiceError, VoiceResult, wire};

const DISCOVERY_BYTES: usize = 74;
const RTP_HEADER: usize = 12;
const NONCE_BYTES: usize = 4;
const TAG_BYTES: usize = 16;
const OPUS_PAYLOAD_TYPE: u8 = 120;
const UDP_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const MAX_DATAGRAM: usize = 4096;
pub(super) const MAX_OPUS_BYTES: usize = 4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Aes256,
    XChaCha20,
}

impl Mode {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Aes256 => "aead_aes256_gcm_rtpsize",
            Self::XChaCha20 => "aead_xchacha20_poly1305_rtpsize",
        }
    }

    pub(super) fn select(modes: &[String]) -> VoiceResult<Self> {
        [Self::Aes256, Self::XChaCha20]
            .into_iter()
            .find(|mode| modes.iter().any(|value| value == mode.name()))
            .ok_or(VoiceError::UnsupportedEncryption)
    }
}

#[derive(Deserialize)]
pub(super) struct VoiceReady {
    pub(super) ssrc: u32,
    pub(super) ip: IpAddr,
    pub(super) port: u16,
    pub(super) modes: Vec<String>,
}

pub(super) struct Udp {
    pub(super) socket: UdpSocket,
    pub(super) ssrc: u32,
    pub(super) mode: Mode,
}

impl Udp {
    pub(super) async fn connect(ready: VoiceReady) -> VoiceResult<Self> {
        let ip = ready.ip;
        if ready.port == 0 || ready.ssrc == 0 || !valid_address(ip) {
            return Err(VoiceError::InvalidPayload);
        }
        Self::bind(
            ready.ssrc,
            SocketAddr::new(ip, ready.port),
            Mode::select(&ready.modes)?,
        )
        .await
    }

    pub(super) async fn bind(ssrc: u32, remote: SocketAddr, mode: Mode) -> VoiceResult<Self> {
        let wildcard = match remote.ip() {
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        };
        let socket = UdpSocket::bind((wildcard, 0))
            .await
            .map_err(|_| VoiceError::Udp)?;
        socket.connect(remote).await.map_err(|_| VoiceError::Udp)?;
        Ok(Self { socket, ssrc, mode })
    }

    pub(super) async fn send(&self, packet: &[u8]) -> VoiceResult<()> {
        let sent = wire::before(Instant::now() + UDP_WRITE_TIMEOUT, self.socket.send(packet))
            .await?
            .map_err(|_| VoiceError::Udp)?;
        if sent != packet.len() {
            return Err(VoiceError::Udp);
        }
        Ok(())
    }

    pub(super) async fn discover(&self) -> VoiceResult<()> {
        let mut request = [0; DISCOVERY_BYTES];
        request[..4].copy_from_slice(&[0, 1, 0, 70]);
        request[4..8].copy_from_slice(&self.ssrc.to_be_bytes());
        self.send(&request).await
    }

    pub(super) fn discovered(&self, packet: &[u8]) -> Option<SocketAddr> {
        if packet.len() != DISCOVERY_BYTES
            || packet[..4] != [0, 2, 0, 70]
            || packet[4..8] != self.ssrc.to_be_bytes()
        {
            return None;
        }
        let bytes = &packet[8..72];
        let end = bytes.iter().position(|byte| *byte == 0)?;
        let ip: IpAddr = std::str::from_utf8(&bytes[..end]).ok()?.parse().ok()?;
        let port = u16::from_be_bytes([packet[72], packet[73]]);
        (!ip.is_unspecified() && port != 0).then_some(SocketAddr::new(ip, port))
    }
}

fn valid_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !ip.is_unspecified()
                && !ip.is_loopback()
                && !ip.is_multicast()
                && !ip.is_private()
                && !ip.is_link_local()
                && !ip.is_broadcast()
        }
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or_else(
            || {
                !ip.is_unspecified()
                    && !ip.is_loopback()
                    && !ip.is_multicast()
                    && !ip.is_unique_local()
                    && !ip.is_unicast_link_local()
            },
            |ip| valid_address(IpAddr::V4(ip)),
        ),
    }
}

pub(super) struct Rtp {
    pub(super) sequence: u16,
    pub(super) timestamp: u32,
    pub(super) ssrc: u32,
    pub(super) payload: Vec<u8>,
}

pub(super) struct Transport {
    cipher: Cipher,
    counter: u32,
    sequence: u16,
    timestamp: u32,
}

enum Cipher {
    Aes256(Box<Aes256Gcm>),
    XChaCha20(Box<XChaCha20Poly1305>),
}

impl Transport {
    pub(super) fn new(mode: Mode, key: Zeroizing<[u8; 32]>) -> VoiceResult<Self> {
        let cipher = match mode {
            Mode::Aes256 => Cipher::Aes256(Box::new(Aes256Gcm::new((&*key).into()))),
            Mode::XChaCha20 => Cipher::XChaCha20(Box::new(XChaCha20Poly1305::new((&*key).into()))),
        };
        let mut random = [0; 10];
        getrandom::fill(&mut random).map_err(|_| VoiceError::Randomness)?;
        Ok(Self {
            cipher,
            counter: u32::from_be_bytes([random[0], random[1], random[2], random[3]]),
            sequence: u16::from_be_bytes([random[4], random[5]]),
            timestamp: u32::from_be_bytes([random[6], random[7], random[8], random[9]]),
        })
    }

    pub(super) fn encode(&mut self, ssrc: u32, samples: u16, audio: &[u8]) -> VoiceResult<Vec<u8>> {
        if audio.len() + RTP_HEADER + TAG_BYTES + NONCE_BYTES > MAX_DATAGRAM {
            return Err(VoiceError::InvalidOpus);
        }
        let suffix = self.counter.to_be_bytes();
        // Advance before encryption or I/O so a failed send cannot reuse a nonce.
        self.counter = self
            .counter
            .checked_add(1)
            .ok_or(VoiceError::NonceExhausted)?;
        let mut header = [0; RTP_HEADER];
        header[..2].copy_from_slice(&[0x80, OPUS_PAYLOAD_TYPE]);
        header[2..4].copy_from_slice(&self.sequence.to_be_bytes());
        header[4..8].copy_from_slice(&self.timestamp.to_be_bytes());
        header[8..].copy_from_slice(&ssrc.to_be_bytes());
        self.sequence = self.sequence.wrapping_add(1);
        self.timestamp = self.timestamp.wrapping_add(u32::from(samples));
        let sealed = self
            .crypto(&header, audio, suffix, true)
            .ok_or(VoiceError::Encryption)?;
        Ok([header.as_slice(), &sealed, &suffix].concat())
    }

    pub(super) fn decode(&self, packet: &[u8]) -> Option<Rtp> {
        if !(RTP_HEADER + TAG_BYTES + NONCE_BYTES..=MAX_DATAGRAM).contains(&packet.len())
            || packet[0] >> 6 != 2
            || packet[1] & 0x7f != OPUS_PAYLOAD_TYPE
        {
            return None;
        }
        let has_extensions = packet[0] & 0x10 != 0;
        let base_len = RTP_HEADER + usize::from(packet[0] & 0x0f) * 4;
        let header_len = base_len + usize::from(has_extensions) * 4;
        let end = packet.len() - NONCE_BYTES;
        let suffix = packet[end..].try_into().ok()?;
        let mut data = self.crypto(
            packet.get(..header_len)?,
            packet.get(header_len..end)?,
            suffix,
            false,
        )?;
        if packet[0] & 0x20 != 0 {
            let padding = usize::from(*data.last()?);
            if padding == 0 || padding > data.len() {
                return None;
            }
            data.truncate(data.len() - padding);
        }
        if has_extensions {
            let words = u16::from_be_bytes(packet[base_len + 2..header_len].try_into().ok()?);
            let len = usize::from(words) * 4;
            if len > data.len() {
                return None;
            }
            data.drain(..len);
        }
        if data.is_empty() {
            return None;
        }
        Some(Rtp {
            sequence: u16::from_be_bytes(packet[2..4].try_into().ok()?),
            timestamp: u32::from_be_bytes(packet[4..8].try_into().ok()?),
            ssrc: u32::from_be_bytes(packet[8..12].try_into().ok()?),
            payload: data,
        })
    }

    fn crypto(
        &self,
        header: &[u8],
        data: &[u8],
        suffix: [u8; 4],
        encrypt: bool,
    ) -> Option<Vec<u8>> {
        let payload = Payload {
            msg: data,
            aad: header,
        };
        match &self.cipher {
            Cipher::Aes256(cipher) => {
                let nonce = nonce::<12>(suffix);
                if encrypt {
                    cipher.encrypt((&nonce).into(), payload).ok()
                } else {
                    cipher.decrypt((&nonce).into(), payload).ok()
                }
            }
            Cipher::XChaCha20(cipher) => {
                let nonce = nonce::<24>(suffix);
                if encrypt {
                    cipher.encrypt((&nonce).into(), payload).ok()
                } else {
                    cipher.decrypt((&nonce).into(), payload).ok()
                }
            }
        }
    }
}

fn nonce<const N: usize>(suffix: [u8; 4]) -> [u8; N] {
    let mut nonce = [0; N];
    nonce[..4].copy_from_slice(&suffix);
    nonce
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtp_ciphers_authenticate_headers_and_handle_wrapping_and_extensions() {
        for mode in [Mode::Aes256, Mode::XChaCha20] {
            let mut transport = Transport::new(mode, Zeroizing::new([42; 32])).unwrap();
            transport.sequence = u16::MAX;
            transport.timestamp = u32::MAX - 100;
            transport.counter = 15;
            let first = transport.encode(17, 120, &[1, 2, 3]).unwrap();
            let packet = transport.decode(&first).unwrap();
            assert_eq!(
                (packet.ssrc, packet.sequence, packet.timestamp),
                (17, u16::MAX, u32::MAX - 100)
            );
            assert_eq!(packet.payload, [1, 2, 3]);
            let mut second = transport.encode(17, 120, &[4, 5, 6]).unwrap();
            let packet = transport.decode(&second).unwrap();
            assert_eq!((packet.sequence, packet.timestamp), (0, 19));
            second[8] ^= 1;
            assert!(transport.decode(&second).is_none());

            // RTP padding, one CSRC, and one 32-bit extension data word.
            let header = [
                0xb1, 120, 0, 1, 0, 0, 0, 4, 0, 0, 0, 17, 0, 0, 0, 33, 0xbe, 0xde, 0, 1,
            ];
            let suffix = 17_u32.to_be_bytes();
            let body = transport
                .crypto(&header, &[0x11, 0, 0, 0, 7, 8, 0, 2], suffix, true)
                .unwrap();
            let mut frame = [header.as_slice(), &body, &suffix].concat();
            assert_eq!(transport.decode(&frame).unwrap().payload, [7, 8]);
            frame[19] = 2;
            assert!(transport.decode(&frame).is_none());

            transport.counter = u32::MAX;
            assert!(matches!(
                transport.encode(17, 120, &[1]),
                Err(VoiceError::NonceExhausted)
            ));
        }
    }
}
