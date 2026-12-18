//! Saída única que soma o áudio de cada pessoa, com volume próprio.

use crate::{CHANNELS, SAMPLE_RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

/// Máximo guardado por pessoa (400 ms): acima disso descarta o mais antigo para não acumular atraso.
const MAX_QUEUED: usize = SAMPLE_RATE as usize * CHANNELS * 2 / 5;

struct Track {
    queue: VecDeque<f32>,
    volume: f32,
}

#[derive(Default)]
pub struct Mixer {
    tracks: HashMap<String, Track>,
}

impl Mixer {
    /// Acrescenta PCM estéreo 48 kHz recebido de `peer`.
    pub fn push(&mut self, peer: &str, samples: &[f32]) {
        let track = self.tracks.entry(peer.to_owned()).or_insert(Track {
            queue: VecDeque::new(),
            volume: 1.0,
        });
        let samples = &samples[samples.len().saturating_sub(MAX_QUEUED) & !1..];
        let overflow = (track.queue.len() + samples.len()).saturating_sub(MAX_QUEUED);
        track.queue.drain(..overflow.min(track.queue.len()));
        track.queue.extend(samples);
    }

    /// Volume de 0.0 (mudo) a 2.0 (dobro); vale também para quem ainda não mandou áudio.
    pub fn set_volume(&mut self, peer: &str, volume: f32) {
        self.tracks
            .entry(peer.to_owned())
            .or_insert(Track {
                queue: VecDeque::new(),
                volume: 1.0,
            })
            .volume = volume.clamp(0.0, 2.0);
    }

    pub fn volume(&self, peer: &str) -> f32 {
        self.tracks.get(peer).map_or(1.0, |t| t.volume)
    }

    pub fn remove(&mut self, peer: &str) {
        self.tracks.remove(peer);
    }

    /// Preenche `out` (estéreo intercalado) com a soma de todos; falta de dados vira silêncio.
    pub fn mix(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        for track in self.tracks.values_mut() {
            let n = out.len().min(track.queue.len());
            for (dst, src) in out.iter_mut().zip(track.queue.drain(..n)) {
                *dst += src * track.volume;
            }
        }
        for s in out {
            *s = s.clamp(-1.0, 1.0);
        }
    }
}

/// Toca o `Mixer` no dispositivo de saída padrão enquanto existir.
pub struct Output {
    _stream: cpal::Stream,
}

impl Output {
    pub fn start(mixer: Arc<Mutex<Mixer>>) -> Result<Self, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("Nenhum dispositivo de saída de áudio disponível.")?;
        let supported = device
            .default_output_config()
            .map_err(|_| "Não foi possível configurar a saída de áudio.")?;
        // shortcut: sem reamostragem; exige saída a 48 kHz (padrão do Windows). Reamostrar se aparecer 44,1 kHz.
        if supported.sample_rate().0 != SAMPLE_RATE {
            return Err(format!(
                "A saída de áudio está em {} Hz; configure-a para 48000 Hz.",
                supported.sample_rate().0
            ));
        }
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let channels = config.channels as usize;
        if channels == 0 {
            return Err("Dispositivo de áudio inválido.".into());
        }
        let error = |err| eprintln!("Erro na saída de áudio: {err}");
        let stream = match format {
            SampleFormat::F32 => {
                device.build_output_stream(&config, callback::<f32>(mixer, channels), error, None)
            }
            SampleFormat::I16 => {
                device.build_output_stream(&config, callback::<i16>(mixer, channels), error, None)
            }
            SampleFormat::U16 => {
                device.build_output_stream(&config, callback::<u16>(mixer, channels), error, None)
            }
            _ => return Err("Formato de áudio de saída não suportado.".into()),
        }
        .map_err(|_| "Não foi possível abrir a saída de áudio.")?;
        stream
            .play()
            .map_err(|_| "Não foi possível iniciar a saída de áudio.")?;
        Ok(Self { _stream: stream })
    }
}

fn callback<T: SizedSample + FromSample<f32>>(
    mixer: Arc<Mutex<Mixer>>,
    channels: usize,
) -> impl FnMut(&mut [T], &cpal::OutputCallbackInfo) + Send + 'static {
    let mut stereo = Vec::new();
    move |out: &mut [T], _| {
        stereo.resize(out.len() / channels * CHANNELS, 0.0);
        match mixer.try_lock() {
            Ok(mut mixer) => mixer.mix(&mut stereo),
            Err(_) => stereo.fill(0.0),
        }
        write_frames(out, channels, &stereo);
    }
}

/// Espalha estéreo em `channels` canais: mono recebe a média, extras ficam em silêncio.
fn write_frames<T: cpal::Sample + FromSample<f32>>(out: &mut [T], channels: usize, stereo: &[f32]) {
    for (frame, lr) in out.chunks_mut(channels).zip(stereo.as_chunks::<2>().0) {
        for (index, sample) in frame.iter_mut().enumerate() {
            let value = match (channels, index) {
                (1, _) => (lr[0] + lr[1]) / 2.0,
                (_, 0 | 1) => lr[index],
                _ => 0.0,
            };
            *sample = T::from_sample(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_peers_with_their_own_volume() {
        let mut mixer = Mixer::default();
        mixer.push("ana", &[0.5, 0.5, 0.5, 0.5]);
        mixer.push("bia", &[0.2, -0.2]);
        mixer.set_volume("bia", 0.5);
        let mut out = [0.0; 6];
        mixer.mix(&mut out);
        assert_eq!(out, [0.6, 0.4, 0.5, 0.5, 0.0, 0.0]);
        mixer.set_volume("ana", 0.0);
        mixer.push("ana", &[1.0, 1.0]);
        mixer.mix(&mut out[..2]);
        assert_eq!(&out[..2], &[0.0, 0.0]);
        assert_eq!(mixer.volume("ninguem"), 1.0);
    }

    #[test]
    fn clamps_sum_and_bounds_queue() {
        let mut mixer = Mixer::default();
        mixer.push("a", &[0.9, 0.9]);
        mixer.push("b", &[0.9, -0.9]);
        let mut out = [0.0; 2];
        mixer.mix(&mut out);
        assert_eq!(out, [1.0, 0.0]);

        mixer.push("a", &vec![0.1; MAX_QUEUED + 10]);
        mixer.push("a", &[0.7, 0.7]);
        assert_eq!(mixer.tracks["a"].queue.len(), MAX_QUEUED);
        assert_eq!(mixer.tracks["a"].queue.back(), Some(&0.7));
    }

    #[test]
    fn spreads_stereo_to_device_channels() {
        let mut mono = [0.0f32; 2];
        write_frames(&mut mono, 1, &[0.2, 0.4, 1.0, 0.0]);
        assert!((mono[0] - 0.3).abs() < 1e-6 && mono[1] == 0.5);
        let mut surround = [9.0f32; 4];
        write_frames(&mut surround, 4, &[0.1, 0.2]);
        assert_eq!(surround, [0.1, 0.2, 0.0, 0.0]);
    }
}
