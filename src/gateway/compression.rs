use flate2::{Decompress, FlushDecompress, Status};

use super::{Frame, GatewayError, socket::MAX_MESSAGE_BYTES};

const FLUSH_SUFFIX: [u8; 4] = [0, 0, 255, 255];

/// Transport compression for incoming Discord Gateway packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayCompression {
    None,
    ZlibStream,
}

impl GatewayCompression {
    pub(super) const fn query(self) -> &'static str {
        match self {
            Self::None => "",
            Self::ZlibStream => "&compress=zlib-stream",
        }
    }
}

pub(super) struct Decoder {
    packet: Vec<u8>,
    compressed: Vec<u8>,
    inflater: Option<Decompress>,
}

impl Decoder {
    pub(super) fn new(compression: GatewayCompression) -> Self {
        Self {
            packet: Vec::new(),
            compressed: Vec::new(),
            inflater: (compression == GatewayCompression::ZlibStream)
                .then(|| Decompress::new(true)),
        }
    }

    pub(super) fn buffer(&mut self) -> &mut Vec<u8> {
        self.packet.clear();
        &mut self.packet
    }

    pub(super) fn frame(&mut self, text: bool) -> Result<Option<Frame>, GatewayError> {
        match self.inflater.as_mut() {
            None if text => parse(&self.packet).map(Some),
            Some(inflater) if !text => {
                if self.packet.len() + self.compressed.len() > MAX_MESSAGE_BYTES {
                    return Err(GatewayError::InvalidPayload);
                }
                self.compressed.extend_from_slice(&self.packet);
                if !self.compressed.ends_with(&FLUSH_SUFFIX) {
                    return Ok(None);
                }
                self.packet.clear();
                inflate(inflater, &self.compressed, &mut self.packet)?;
                self.compressed.clear();
                parse(&self.packet).map(Some)
            }
            _ => Err(GatewayError::InvalidPayload),
        }
    }
}

fn inflate(
    inflater: &mut Decompress,
    input: &[u8],
    output: &mut Vec<u8>,
) -> Result<(), GatewayError> {
    let mut offset = 0;
    let mut chunk = [0; 8192];
    loop {
        let before_in = inflater.total_in();
        let before_out = inflater.total_out();
        let status = inflater
            .decompress(&input[offset..], &mut chunk, FlushDecompress::Sync)
            .map_err(|_| GatewayError::InvalidPayload)?;
        let consumed = (inflater.total_in() - before_in) as usize;
        let written = (inflater.total_out() - before_out) as usize;
        offset += consumed;
        if status == Status::StreamEnd || output.len() + written > MAX_MESSAGE_BYTES {
            return Err(GatewayError::InvalidPayload);
        }
        output.extend_from_slice(&chunk[..written]);
        if offset == input.len() && written < chunk.len() {
            return Ok(());
        }
        if consumed == 0 && written == 0 {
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
    fn reassembles_fragmented_packets_in_a_shared_zlib_context() {
        let mut compressor = Compress::new(Compression::default(), true);
        let mut decoder = Decoder::new(GatewayCompression::ZlibStream);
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
        let mut decoder = Decoder::new(GatewayCompression::ZlibStream);
        decoder
            .buffer()
            .extend_from_slice(&[18, 47, 1, 0, 0, 255, 255]);
        assert!(matches!(
            decoder.frame(false),
            Err(GatewayError::InvalidPayload)
        ));
        let mut compressor = Compress::new(Compression::fast(), true);
        let packet = compressed(&mut compressor, &vec![b' '; MAX_MESSAGE_BYTES + 1]);
        let mut decoder = Decoder::new(GatewayCompression::ZlibStream);
        decoder.buffer().extend_from_slice(&packet);
        assert!(matches!(
            decoder.frame(false),
            Err(GatewayError::InvalidPayload)
        ));
    }
}
