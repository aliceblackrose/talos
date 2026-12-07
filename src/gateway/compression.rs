use flate2::{Decompress, FlushDecompress, Status};

use super::{Frame, GatewayError, socket::MAX_MESSAGE_BYTES};

#[cfg(feature = "gateway-zstd")]
mod zstd;

const FLUSH_SUFFIX: [u8; 4] = [0, 0, 255, 255];

/// Transport compression for incoming Discord Gateway packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayCompression {
    None,
    ZlibStream,
    #[cfg(feature = "gateway-zstd")]
    ZstdStream,
}

impl GatewayCompression {
    pub(super) const fn query(self) -> &'static str {
        match self {
            Self::None => "",
            Self::ZlibStream => "&compress=zlib-stream",
            #[cfg(feature = "gateway-zstd")]
            Self::ZstdStream => "&compress=zstd-stream",
        }
    }
}

pub(super) struct Decoder {
    packet: Vec<u8>,
    scratch: Vec<u8>,
    codec: Codec,
}

enum Codec {
    Plain,
    Zlib(Decompress),
    #[cfg(feature = "gateway-zstd")]
    Zstd(zstd::Decoder),
}

impl Decoder {
    pub(super) fn new(compression: GatewayCompression) -> Result<Self, GatewayError> {
        let codec = match compression {
            GatewayCompression::None => Codec::Plain,
            GatewayCompression::ZlibStream => Codec::Zlib(Decompress::new(true)),
            #[cfg(feature = "gateway-zstd")]
            GatewayCompression::ZstdStream => Codec::Zstd(zstd::Decoder::new()?),
        };
        Ok(Self {
            packet: Vec::new(),
            scratch: Vec::new(),
            codec,
        })
    }

    pub(super) fn buffer(&mut self) -> &mut Vec<u8> {
        &mut self.packet
    }

    pub(super) fn frame(&mut self, text: bool) -> Result<Option<Frame>, GatewayError> {
        let frame = match (&mut self.codec, text) {
            (Codec::Plain, true) => parse(&self.packet),
            (Codec::Zlib(inflater), false) => {
                if self.packet.len() > MAX_MESSAGE_BYTES {
                    return Err(GatewayError::InvalidPayload);
                }
                // The WebSocket receiver appends to the buffer. Keep partial
                // compressed messages there until the flush marker arrives.
                if !self.packet.ends_with(&FLUSH_SUFFIX) {
                    return Ok(None);
                }
                let written = inflate(inflater, &self.packet, &mut self.scratch)?;
                parse(&self.scratch[..written])
            }
            #[cfg(feature = "gateway-zstd")]
            (Codec::Zstd(decoder), false) => {
                let written = decoder.decode(&self.packet, &mut self.scratch)?;
                parse(&self.scratch[..written])
            }
            _ => Err(GatewayError::InvalidPayload),
        };
        self.packet.clear();
        frame.map(Some)
    }
}

fn output_space(output: &mut Vec<u8>, written: usize) -> &mut [u8] {
    if written == output.len() {
        // One extra byte distinguishes a payload at the limit from one over it.
        let size = (output.len() * 2).clamp(8192, MAX_MESSAGE_BYTES + 1);
        output.reserve_exact(size - output.len());
        output.resize(size, 0);
    }
    &mut output[written..]
}

fn inflate(
    inflater: &mut Decompress,
    input: &[u8],
    output: &mut Vec<u8>,
) -> Result<usize, GatewayError> {
    let mut offset = 0;
    let mut written = 0;
    loop {
        let space = output_space(output, written);
        let before_in = inflater.total_in();
        let before_out = inflater.total_out();
        let status = inflater
            .decompress(&input[offset..], space, FlushDecompress::Sync)
            .map_err(|_| GatewayError::InvalidPayload)?;
        let consumed = (inflater.total_in() - before_in) as usize;
        let produced = (inflater.total_out() - before_out) as usize;
        offset += consumed;
        written += produced;
        if status == Status::StreamEnd || written > MAX_MESSAGE_BYTES {
            return Err(GatewayError::InvalidPayload);
        }
        if offset == input.len() && produced < space.len() {
            return Ok(written);
        }
        if consumed == 0 && produced == 0 {
            return Err(GatewayError::InvalidPayload);
        }
    }
}

fn parse(bytes: &[u8]) -> Result<Frame, GatewayError> {
    serde_json::from_slice(bytes).map_err(|_| GatewayError::InvalidPayload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compress, Compression, FlushCompress};

    fn compressed(compressor: &mut Compress, input: &[u8]) -> Vec<u8> {
        let mut output = Vec::with_capacity(input.len() + 8192);
        compressor
            .compress_vec(input, &mut output, FlushCompress::Sync)
            .unwrap();
        assert!(output.ends_with(&FLUSH_SUFFIX));
        output
    }

    #[test]
    #[ignore = "manual release benchmark"]
    fn perf_gateway_decode() {
        use std::hint::black_box;

        use serde_json::json;

        for channels in [0, 160] {
            let frames: Vec<_> = (1..=256)
                .map(|sequence| {
                    let frame = if channels == 0 {
                        json!({"op":0,"s":sequence,"t":"MESSAGE_CREATE","d":{
                            "id": (1_123_456_789_012_345_678_u64 + sequence).to_string(),
                            "channel_id":"123456789012345679",
                            "author":{"id":"123456789012345680","username":"fixture"},
                            "content": format!("Status update {sequence}. The deployment finished and checks are green."),
                            "attachments":[], "mentions":[], "embeds":[]
                        }})
                    } else {
                        let channels: Vec<_> = (0..channels).map(|index| json!({
                            "id": (1_123_456_789_012_345_678_u64 + sequence * 1000 + index).to_string(),
                            "type": 0, "name": format!("project-{index}"), "position": index,
                            "topic": format!("Discussion and status updates for project {index}"),
                        })).collect();
                        json!({"op":0,"s":sequence,"t":"GUILD_CREATE","d":{"id":"123456789012345679","channels":channels}})
                    };
                    serde_json::to_vec(&frame).unwrap()
                })
                .collect();
            let mut compressor = Compress::new(Compression::default(), true);
            let packets: Vec<_> = frames
                .iter()
                .map(|frame| compressed(&mut compressor, frame))
                .collect();
            let name = if channels == 0 {
                "message-create"
            } else {
                "guild-create"
            };
            println!(
                "FIXTURE {name} mean-plain-bytes={} mean-zlib-bytes={}",
                frames.iter().map(Vec::len).sum::<usize>() / frames.len(),
                packets.iter().map(Vec::len).sum::<usize>() / packets.len()
            );
            crate::benchmarks::measure(&format!("gateway/json/{name}"), frames.len(), || {
                let mut decoder = Decoder::new(GatewayCompression::None).unwrap();
                for frame in &frames {
                    decoder.buffer().extend_from_slice(black_box(frame));
                    black_box(decoder.frame(true).unwrap().unwrap());
                }
            });
            for fragmented in [false, true] {
                let form = if fragmented { "split" } else { "whole" };
                crate::benchmarks::measure(
                    &format!("gateway/zlib/{name}/{form}"),
                    packets.len(),
                    || {
                        let mut decoder = Decoder::new(GatewayCompression::ZlibStream).unwrap();
                        for packet in &packets {
                            let packet = black_box(packet.as_slice());
                            let tail = if fragmented {
                                let (first, tail) = packet.split_at(packet.len() - 2);
                                decoder.buffer().extend_from_slice(first);
                                assert!(decoder.frame(false).unwrap().is_none());
                                tail
                            } else {
                                packet
                            };
                            decoder.buffer().extend_from_slice(tail);
                            black_box(decoder.frame(false).unwrap().unwrap());
                        }
                    },
                );
            }
            #[cfg(feature = "gateway-zstd")]
            {
                let mut compressor = zstd_safe::CCtx::create();
                let packets: Vec<_> = frames
                    .iter()
                    .map(|frame| zstd::flush_fixture(&mut compressor, frame))
                    .collect();
                println!(
                    "FIXTURE {name} mean-zstd-bytes={}",
                    packets.iter().map(Vec::len).sum::<usize>() / packets.len()
                );
                crate::benchmarks::measure(&format!("gateway/zstd/{name}"), packets.len(), || {
                    let mut decoder = Decoder::new(GatewayCompression::ZstdStream).unwrap();
                    for packet in &packets {
                        decoder.buffer().extend_from_slice(black_box(packet));
                        black_box(decoder.frame(false).unwrap().unwrap());
                    }
                });
            }
        }
    }

    #[test]
    fn reassembles_fragmented_packets_in_a_shared_zlib_context() {
        let mut compressor = Compress::new(Compression::default(), true);
        let mut decoder = Decoder::new(GatewayCompression::ZlibStream).unwrap();
        let packet = compressed(
            &mut compressor,
            br#"{"op":10,"d":{"heartbeat_interval":45000}}"#,
        );
        let cut = packet.len() - 2;
        decoder.buffer().extend_from_slice(&packet[..cut]);
        assert!(decoder.frame(false).unwrap().is_none());
        decoder.buffer().extend_from_slice(&packet[cut..]);
        assert_eq!(decoder.frame(false).unwrap().unwrap().op, 10);
        let packet = compressed(&mut compressor, br#"{"op":11}"#);
        decoder.buffer().extend_from_slice(&packet);
        assert_eq!(decoder.frame(false).unwrap().unwrap().op, 11);
    }

    #[test]
    fn rejects_invalid_streams_and_excess_decompressed_output() {
        let mut decoder = Decoder::new(GatewayCompression::ZlibStream).unwrap();
        decoder
            .buffer()
            .extend_from_slice(&[18, 47, 1, 0, 0, 255, 255]);
        assert!(matches!(
            decoder.frame(false),
            Err(GatewayError::InvalidPayload)
        ));
        let mut compressor = Compress::new(Compression::fast(), true);
        let packet = compressed(&mut compressor, &vec![b' '; MAX_MESSAGE_BYTES + 1]);
        let mut decoder = Decoder::new(GatewayCompression::ZlibStream).unwrap();
        decoder.buffer().extend_from_slice(&packet);
        assert!(matches!(
            decoder.frame(false),
            Err(GatewayError::InvalidPayload)
        ));
    }

    #[test]
    fn caps_combined_zlib_input_across_websocket_messages() {
        let mut decoder = Decoder::new(GatewayCompression::ZlibStream).unwrap();
        decoder.buffer().resize(MAX_MESSAGE_BYTES - 3, 0);
        assert!(decoder.frame(false).unwrap().is_none());
        decoder.buffer().extend_from_slice(&FLUSH_SUFFIX);
        assert!(matches!(
            decoder.frame(false),
            Err(GatewayError::InvalidPayload)
        ));
    }

    #[test]
    fn accepts_decompressed_output_at_the_limit_and_reuses_the_buffer() {
        let mut payload = br#"{"op":10}"#.to_vec();
        payload.resize(MAX_MESSAGE_BYTES, b' ');
        let next = br#"{"op":11}"#;

        let mut zlib = Compress::new(Compression::fast(), true);
        let mut decoder = Decoder::new(GatewayCompression::ZlibStream).unwrap();
        for (input, op) in [(payload.as_slice(), 10), (next.as_slice(), 11)] {
            decoder.buffer().extend(compressed(&mut zlib, input));
            assert_eq!(decoder.frame(false).unwrap().unwrap().op, op);
        }

        #[cfg(feature = "gateway-zstd")]
        {
            let mut zstd = zstd_safe::CCtx::create();
            let mut decoder = Decoder::new(GatewayCompression::ZstdStream).unwrap();
            for (input, op) in [(payload.as_slice(), 10), (next.as_slice(), 11)] {
                decoder
                    .buffer()
                    .extend(zstd::flush_fixture(&mut zstd, input));
                assert_eq!(decoder.frame(false).unwrap().unwrap().op, op);
            }
        }
    }
}
