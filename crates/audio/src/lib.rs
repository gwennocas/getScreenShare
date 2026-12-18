//! Áudio do getScreenShare: captura do som do computador sem o Discord
//! (Windows 10 2004+), Opus e saída mixada com volume por pessoa.
//!
//! Formato interno único: PCM f32 intercalado, 48 kHz, estéreo.

#[cfg(windows)]
pub mod capture;
pub mod codec;
#[cfg(windows)]
pub mod discord;
pub mod mixer;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// Quadro Opus de 20 ms (o padrão do WebRTC).
pub const FRAME_SAMPLES: usize = 960;

/// Pico e RMS de um trecho, em escala 0..1.
pub fn levels(samples: &[f32]) -> (f32, f32) {
    let peak = samples.iter().fold(0f32, |m, s| m.max(s.abs()));
    let rms = if samples.is_empty() {
        0.0
    } else {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    };
    (peak, rms)
}

/// Converte para decibéis relativos ao fundo de escala (dBFS).
pub fn dbfs(level: f32) -> f32 {
    20.0 * level.max(1e-9).log10()
}

#[cfg(test)]
mod tests {
    #[test]
    fn levels_of_full_scale_square() {
        let (peak, rms) = super::levels(&[1.0, -1.0, 1.0, -1.0]);
        assert_eq!(peak, 1.0);
        assert!((rms - 1.0).abs() < 1e-6);
        assert!(super::dbfs(rms).abs() < 1e-3);
        assert_eq!(super::levels(&[]), (0.0, 0.0));
    }
}
