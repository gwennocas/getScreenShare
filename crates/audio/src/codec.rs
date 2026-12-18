//! Opus (48 kHz, estéreo, quadros de 20 ms) via `opus-rs`, em Rust puro.

use crate::{CHANNELS, FRAME_SAMPLES, SAMPLE_RATE};
use opus_rs::{Application, OpusDecoder, OpusEncoder};

/// Maior pacote Opus possível (RFC 6716).
const MAX_PACKET: usize = 1275;

pub struct Encoder {
    inner: OpusEncoder,
    pending: Vec<f32>,
}

impl Encoder {
    /// `bitrate` em bits/s; 96 000 é bom para música/jogos em estéreo.
    pub fn new(bitrate: i32) -> Result<Self, String> {
        let mut inner = OpusEncoder::new(SAMPLE_RATE as i32, CHANNELS, Application::Audio)
            .map_err(|e| format!("Opus: {e}"))?;
        inner.bitrate_bps = bitrate;
        Ok(Self {
            inner,
            pending: Vec::with_capacity(FRAME_SAMPLES * CHANNELS * 2),
        })
    }

    /// Recebe PCM de qualquer tamanho e devolve um pacote por quadro de 20 ms completo.
    pub fn push(&mut self, pcm: &[f32]) -> Result<Vec<Vec<u8>>, String> {
        self.pending.extend_from_slice(pcm);
        let frame = FRAME_SAMPLES * CHANNELS;
        let mut packets = Vec::new();
        let mut used = 0;
        while self.pending.len() - used >= frame {
            let mut out = vec![0u8; MAX_PACKET];
            let len = self
                .inner
                .encode(&self.pending[used..used + frame], FRAME_SAMPLES, &mut out)
                .map_err(|e| format!("Opus: {e}"))?;
            out.truncate(len);
            packets.push(out);
            used += frame;
        }
        self.pending.drain(..used);
        Ok(packets)
    }
}

pub struct Decoder {
    inner: OpusDecoder,
}

impl Decoder {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            inner: OpusDecoder::new(SAMPLE_RATE as i32, CHANNELS)
                .map_err(|e| format!("Opus: {e}"))?,
        })
    }

    /// Decodifica um pacote em 20 ms de PCM. Pacote vazio = perdido (o Opus disfarça a falha).
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<f32>, String> {
        let mut out = vec![0f32; FRAME_SAMPLES * CHANNELS];
        let frames = self
            .inner
            .decode(packet, FRAME_SAMPLES, &mut out)
            .map_err(|e| format!("Opus: {e}"))?;
        out.truncate(frames * CHANNELS);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_a_tone() {
        // 1 s de 440 Hz em estéreo, entregue em pedaços de 10 ms como a captura.
        let tone: Vec<f32> = (0..SAMPLE_RATE as usize)
            .flat_map(|i| {
                let s = 0.5 * (i as f32 * 440.0 * std::f32::consts::TAU / SAMPLE_RATE as f32).sin();
                [s, s]
            })
            .collect();
        let mut encoder = Encoder::new(96_000).unwrap();
        let mut decoder = Decoder::new().unwrap();
        let mut decoded = Vec::new();
        for chunk in tone.chunks(480 * CHANNELS) {
            for packet in encoder.push(chunk).unwrap() {
                assert!(!packet.is_empty() && packet.len() <= MAX_PACKET);
                decoded.extend(decoder.decode(&packet).unwrap());
            }
        }
        assert_eq!(decoded.len(), tone.len());
        let (_, rms_in) = crate::levels(&tone);
        // Pula o início (atraso do codec) e compara a energia.
        let (_, rms_out) = crate::levels(&decoded[decoded.len() / 2..]);
        assert!((rms_out - rms_in).abs() < 0.05, "rms {rms_in} -> {rms_out}");
        // Perda de pacote não quebra o decodificador.
        assert_eq!(decoder.decode(&[]).unwrap().len(), FRAME_SAMPLES * CHANNELS);
    }
}
