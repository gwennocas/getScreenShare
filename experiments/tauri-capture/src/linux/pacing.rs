//! Decisões da transmissão que não dependem de hardware: tamanho de saída,
//! ritmo dos quadros e adaptação à internet e ao processador.

use std::time::{Duration, Instant};

/// Maior lado e menor lado que os encoders H.264 comuns aceitam com folga.
const ENCODER_LIMIT: (u32, u32) = (3840, 2160);

/// Tamanho de saída: cabe em `limit` (em pé ou deitado), mantém a proporção,
/// nunca aumenta e tem lados pares.
pub fn fit(source: (u32, u32), limit: Option<(u32, u32)>, scale: f64) -> (u32, u32) {
    let (w, h) = (f64::from(source.0.max(2)), f64::from(source.1.max(2)));
    let mut k = 1.0f64;
    for (a, b) in limit.into_iter().chain([ENCODER_LIMIT]) {
        k = k
            .min(f64::from(a.max(b)) / w.max(h))
            .min(f64::from(a.min(b)) / w.min(h));
    }
    let k = (k * scale).min(1.0);
    let even = |v: f64| ((v * k / 2.0).round() as u32 * 2).max(16);
    (even(w), even(h))
}

/// Espaça os quadros. Quem chama guarda o quadro mais novo e envia quando
/// `ready_at` chegar, então a última mudança da tela nunca se perde.
pub struct Pacer {
    interval: Duration,
    due: Option<Instant>,
}

impl Pacer {
    pub fn new(fps: f64) -> Self {
        Self {
            interval: interval(fps),
            due: None,
        }
    }

    pub fn set_fps(&mut self, fps: f64) {
        self.interval = interval(fps);
    }

    /// Momento a partir do qual o próximo quadro pode sair. A tolerância evita
    /// que a oscilação normal de uma tela de 60 Hz derrube quadros a 60 fps.
    pub fn ready_at(&self) -> Option<Instant> {
        self.due.map(|due| due - self.interval / 4)
    }

    pub fn sent(&mut self, now: Instant) {
        self.due = Some(match self.due {
            Some(due) if now < due + self.interval => due + self.interval,
            _ => now + self.interval,
        });
    }
}

fn interval(fps: f64) -> Duration {
    Duration::from_secs_f64(1.0 / fps.clamp(1.0, 240.0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    None,
    Bandwidth,
    Cpu,
}

/// Bits por pixel abaixo dos quais o movimento vira blocos.
const MIN_BPP: f64 = 0.025;
/// Folga exigida para voltar ao tamanho maior, para não ficar alternando.
const UP_BPP: f64 = 0.032;
/// Texto precisa de mais bits por quadro; melhor menos quadros que borrar.
const DETAIL_BPP: f64 = 0.04;
const SCALES: [f64; 5] = [1.0, 0.75, 0.5, 0.375, 0.25];

/// Escolhe resolução e quadros por segundo para a banda disponível.
///
/// Em "fluidez" os quadros são mantidos e a imagem encolhe; em "nitidez" a
/// imagem é mantida e os quadros diminuem.
pub struct Adapt {
    level: usize,
    floor: usize,
    started: Instant,
    changed: Instant,
    cpu_until: Option<Instant>,
    pub limit: Limit,
}

impl Adapt {
    pub fn new(now: Instant) -> Self {
        Self {
            level: 0,
            floor: 0,
            started: now,
            changed: now,
            cpu_until: None,
            limit: Limit::None,
        }
    }

    pub fn scale(&self) -> f64 {
        SCALES[self.level]
    }

    /// `busy` é a fração de quadros que o encoder não deu conta de receber.
    /// Devolve os quadros por segundo a usar.
    pub fn update(
        &mut self,
        now: Instant,
        full: (u32, u32),
        fps: f64,
        bitrate: u64,
        max_bitrate: u64,
        detail: bool,
        busy: f64,
    ) -> f64 {
        let pixels = f64::from(full.0) * f64::from(full.1);
        let rate = bitrate as f64;
        self.limit = Limit::None;

        if detail {
            self.level = 0;
            let affordable = rate / (pixels * DETAIL_BPP);
            if affordable < fps && bitrate < max_bitrate {
                self.limit = Limit::Bandwidth;
                return affordable.clamp(5.0, fps);
            }
            return fps;
        }

        let bpp = |level: usize| rate / (pixels * SCALES[level].powi(2) * fps);
        // Processador sem fôlego: encolhe e só tenta voltar bem depois.
        if busy > 0.25 && now - self.changed > Duration::from_secs(3) && self.level < 4 {
            self.level += 1;
            self.floor = self.level;
            self.changed = now;
            self.cpu_until = Some(now + Duration::from_secs(45));
        }
        if self.cpu_until.is_some_and(|until| now >= until) {
            self.cpu_until = None;
            self.floor = 0;
        }

        // A estimativa de banda começa baixa; não encolhe por isso no começo.
        let warming = now - self.started < Duration::from_secs(6);
        let threshold = if warming { MIN_BPP / 2.0 } else { MIN_BPP };
        while self.level < 4 && bpp(self.level) < threshold {
            self.level += 1;
            self.changed = now;
        }
        if self.level > self.floor
            && bpp(self.level - 1) >= UP_BPP
            && now - self.changed > Duration::from_secs(5)
        {
            self.level -= 1;
            self.changed = now;
        }

        if self.level > 0 {
            self.limit = if self.level <= self.floor {
                Limit::Cpu
            } else {
                Limit::Bandwidth
            };
        } else if bitrate < max_bitrate * 8 / 10 {
            self.limit = Limit::Bandwidth;
        }
        fps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_keeps_aspect_and_never_grows() {
        assert_eq!(fit((1920, 1080), Some((1920, 1080)), 1.0), (1920, 1080));
        assert_eq!(fit((2560, 1440), Some((1920, 1080)), 1.0), (1920, 1080));
        assert_eq!(fit((3440, 1440), Some((1920, 1080)), 1.0), (1920, 804));
        assert_eq!(fit((1080, 1920), Some((1920, 1080)), 1.0), (1080, 1920));
        assert_eq!(fit((800, 600), Some((1920, 1080)), 1.0), (800, 600));
        assert_eq!(fit((1366, 768), None, 0.5), (684, 384));
    }

    #[test]
    fn original_resolution_still_fits_the_encoder() {
        assert_eq!(fit((2560, 1440), None, 1.0), (2560, 1440));
        assert_eq!(fit((5120, 1440), None, 1.0), (3840, 1080));
        assert_eq!(fit((7680, 4320), None, 1.0), (3840, 2160));
    }

    /// Simula uma tela de `hz` e conta quantos quadros saem em 10 segundos.
    fn paced(hz: f64, fps: f64) -> usize {
        let start = Instant::now();
        let mut pacer = Pacer::new(fps);
        let mut sent = 0;
        let mut held: Option<Instant> = None;
        for i in 0..(hz * 10.0) as u32 {
            let now = start + Duration::from_secs_f64(f64::from(i) / hz);
            if let Some(at) = held.filter(|at| *at <= now) {
                pacer.sent(at);
                sent += 1;
            }
            match pacer.ready_at() {
                Some(at) if at > now => held = Some(at),
                _ => {
                    held = None;
                    pacer.sent(now);
                    sent += 1;
                }
            }
        }
        sent
    }

    #[test]
    fn pacing_matches_the_target_rate() {
        for (hz, fps) in [(60.0, 60.0), (144.0, 60.0), (75.0, 60.0), (165.0, 30.0)] {
            let sent = paced(hz, fps) as f64;
            assert!(
                (sent / 10.0 - fps).abs() <= fps * 0.05,
                "{hz} Hz a {fps} fps enviou {sent}"
            );
        }
        // Uma tela mais lenta que o alvo passa inteira.
        assert_eq!(paced(30.0, 60.0), 300);
    }

    #[test]
    fn motion_shrinks_and_detail_slows_down() {
        let start = Instant::now();
        let later = |s| start + Duration::from_secs(s);
        let full = (1920, 1080);
        let max = 6_000_000;

        let mut a = Adapt::new(start);
        assert_eq!(
            a.update(later(1), full, 60.0, 2_500_000, max, false, 0.0),
            60.0
        );
        assert_eq!(a.scale(), 1.0, "não encolhe enquanto a banda está subindo");
        a.update(later(10), full, 60.0, 1_500_000, max, false, 0.0);
        assert_eq!(a.scale(), 0.5);
        assert_eq!(a.limit, Limit::Bandwidth);
        a.update(later(12), full, 60.0, max, max, false, 0.0);
        assert_eq!(a.scale(), 0.5, "espera antes de crescer de novo");
        a.update(later(16), full, 60.0, max, max, false, 0.0);
        a.update(later(22), full, 60.0, max, max, false, 0.0);
        assert_eq!(a.scale(), 1.0);
        assert_eq!(a.limit, Limit::None);

        let mut a = Adapt::new(start);
        let fps = a.update(later(10), full, 60.0, 1_500_000, max, true, 0.0);
        assert_eq!(a.scale(), 1.0);
        assert!((17.0..20.0).contains(&fps), "{fps}");
    }

    #[test]
    fn slow_encoder_shrinks_and_waits_to_recover() {
        let start = Instant::now();
        let later = |s| start + Duration::from_secs(s);
        let mut a = Adapt::new(start);
        let max = 6_000_000;
        a.update(later(5), (1920, 1080), 60.0, max, max, false, 0.5);
        assert_eq!(a.scale(), 0.75);
        assert_eq!(a.limit, Limit::Cpu);
        a.update(later(30), (1920, 1080), 60.0, max, max, false, 0.0);
        assert_eq!(a.scale(), 0.75);
        a.update(later(51), (1920, 1080), 60.0, max, max, false, 0.0);
        assert_eq!(a.scale(), 1.0);
    }
}
