use zstd_safe::{DCtx, DParameter, InBuffer, OutBuffer};

use super::{GatewayError, MAX_MESSAGE_BYTES, output_space};

pub(super) struct Decoder(DCtx<'static>);

impl Decoder {
    pub(super) fn new() -> Result<Self, GatewayError> {
        let mut context = DCtx::try_create().ok_or(GatewayError::CompressionUnavailable)?;
        context
            .set_parameter(DParameter::WindowLogMax(MAX_MESSAGE_BYTES.ilog2()))
            .map_err(|_| GatewayError::CompressionUnavailable)?;
        Ok(Self(context))
    }

    pub(super) fn decode(
        &mut self,
        packet: &[u8],
        decoded: &mut Vec<u8>,
    ) -> Result<usize, GatewayError> {
        let mut input = InBuffer::around(packet);
        let mut written = 0;
        loop {
            let before = input.pos();
            let mut output = OutBuffer::around(output_space(decoded, written));
            self.0
                .decompress_stream(&mut output, &mut input)
                .map_err(|_| GatewayError::InvalidPayload)?;
            let produced = output.pos();
            written += produced;
            if written > MAX_MESSAGE_BYTES {
                return Err(GatewayError::InvalidPayload);
            }
            // Discord flushes one payload per WebSocket message while the
            // zstd frame can stay open. Drain buffered output if the buffer filled.
            if input.pos() == packet.len() && produced < output.capacity() {
                return Ok(written);
            }
            if input.pos() == before && produced == 0 {
                return Err(GatewayError::InvalidPayload);
            }
        }
    }
}

#[cfg(test)]
pub(super) fn flush_fixture(context: &mut zstd_safe::CCtx<'_>, payload: &[u8]) -> Vec<u8> {
    use zstd_safe::zstd_sys::ZSTD_EndDirective::ZSTD_e_flush;

    let mut input = InBuffer::around(payload);
    let mut packet = vec![0; zstd_safe::compress_bound(payload.len())];
    let mut output = OutBuffer::around(&mut packet[..]);
    let pending = context
        .compress_stream2(&mut output, &mut input, ZSTD_e_flush)
        .unwrap();
    assert_eq!(pending, 0);
    assert_eq!(input.pos(), payload.len());
    let written = output.pos();
    packet.truncate(written);
    packet
}

#[cfg(test)]
mod tests {
    use zstd_safe::{CCtx, CParameter};

    use super::*;
    use crate::gateway::compression::{Decoder as PacketDecoder, GatewayCompression};

    #[test]
    fn delivers_each_message_before_the_shared_zstd_frame_ends() {
        let mut encoder = CCtx::create();
        let mut decoder = PacketDecoder::new(GatewayCompression::ZstdStream).unwrap();
        for op in [10, 11] {
            let payload = serde_json::to_vec(&serde_json::json!({
                "op": op,
                "d": {"text": "shared history ".repeat(800)},
            }))
            .unwrap();
            decoder
                .buffer()
                .extend(flush_fixture(&mut encoder, &payload));
            assert_eq!(decoder.frame(false).unwrap().unwrap().op, op);
        }
    }

    #[test]
    fn rejects_invalid_input_oversized_payloads_and_oversized_windows() {
        let mut decoder = Decoder::new().unwrap();
        assert_eq!(
            decoder.decode(b"not zstd", &mut Vec::new()),
            Err(GatewayError::InvalidPayload)
        );

        let mut encoder = CCtx::create();
        let packet = flush_fixture(&mut encoder, &vec![b' '; MAX_MESSAGE_BYTES + 1]);
        let mut decoder = Decoder::new().unwrap();
        assert_eq!(
            decoder.decode(&packet, &mut Vec::new()),
            Err(GatewayError::InvalidPayload)
        );

        let mut encoder = CCtx::create();
        encoder
            .set_parameter(CParameter::WindowLog(MAX_MESSAGE_BYTES.ilog2() + 1))
            .unwrap();
        let packet = flush_fixture(&mut encoder, b"oversized window");
        let mut decoder = Decoder::new().unwrap();
        assert_eq!(
            decoder.decode(&packet, &mut Vec::new()),
            Err(GatewayError::InvalidPayload)
        );
    }
}
