//! Tela ou câmera na sala: recebe os quadros, dita o ritmo, codifica e entrega ao
//! motor WebRTC. Nenhum quadro passa pela página.

use super::{
    camera::Camera,
    debug,
    encoder::{describe, make, Codec, Config, Crop, Encoder, Kind, Unit},
    media_time,
    pacing::{fit, Adapt, Keyframes, Limit, Pacer},
    portal::Portal,
    MediaError, Running,
};
use gstreamer as gst;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use gst::prelude::*;
use std::{
    collections::VecDeque,
    os::fd::{AsRawFd, OwnedFd},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri_plugin_webrtc::{
    CodecName, Encoded, NativeOutput, NativeSource, PreviewOutput, SendParams,
};

/// Uma janela sendo redimensionada muda de tamanho a cada quadro.
const SETTLE: Duration = Duration::from_millis(200);
const STALLED: Duration = Duration::from_secs(3);
const FIRST_FRAME: Duration = Duration::from_secs(3);
/// Uma câmera manda quadros sem parar; o silêncio quer dizer que ela sumiu.
const CAMERA_SILENCE: Duration = Duration::from_secs(6);

/// O que a pessoa escolheu em "Qualidade".
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub size: Option<(u32, u32)>,
    pub fps: f64,
}

/// De onde vêm os quadros.
pub enum Origin {
    Screen(Portal),
    Camera(Camera),
}

impl Origin {
    fn is_camera(&self) -> bool {
        matches!(self, Self::Camera(_))
    }

    /// Espera o sistema encerrar a captura por conta própria.
    async fn closed(&self) {
        match self {
            Self::Screen(portal) => portal.closed().await,
            Self::Camera(_) => std::future::pending().await,
        }
    }

    async fn close(&self) {
        if let Self::Screen(portal) = self {
            portal.close().await;
        }
    }
}

enum Message {
    Frame,
    Encoded,
    Attach(NativeOutput, SendParams),
    Detach(NativeOutput),
    Keyframe,
    Target(u64),
    Preview(Option<PreviewOutput>),
    CaptureFailed(u32, String),
    EncoderFailed(u32, String),
    /// Encerrada pela página (sem motivo) ou pelo sistema.
    Stop(Option<String>),
}

/// O lado que a página e o motor enxergam.
pub struct Video {
    messages: Mutex<mpsc::Sender<Message>>,
    stats: Arc<Mutex<Stats>>,
}

impl Video {
    fn send(&self, message: Message) {
        let _ = self.messages.lock().unwrap().send(message);
    }

    pub fn stop(&self) {
        self.send(Message::Stop(None));
    }

    /// Começa a capturar e espera o primeiro quadro, para que um problema
    /// apareça antes de publicar. Devolve também o tamanho de saída.
    pub async fn start(
        origin: Origin,
        limits: Limits,
        on_end: impl FnOnce(Option<String>) + Send + 'static,
    ) -> Result<(Arc<Self>, (u32, u32)), MediaError> {
        let origin = Arc::new(origin);
        let (tx, rx) = mpsc::channel();
        let (ready, started) = tokio::sync::oneshot::channel();
        let stats = Arc::new(Mutex::new(Stats::default()));

        let watched = origin.clone();
        let closed = tx.clone();
        let watcher = tauri::async_runtime::spawn(async move {
            watched.closed().await;
            let _ = closed.send(Message::Stop(None));
        });

        let worker = Worker {
            messages: tx.clone(),
            origin: origin.clone(),
            limits,
            stats: stats.clone(),
            sinks: Default::default(),
            slot: Default::default(),
            ready: Some(ready),
            opened: Instant::now(),
            arrived: Instant::now(),
            zero_copy: false,
            capture: None,
            capture_generation: 0,
            encoder: None,
            encoder_generation: 0,
            rejected: Vec::new(),
            frame: None,
            fresh: false,
            repeats: 0,
            last_push: None,
            params: None,
            target: None,
            pacer: Pacer::new(limits.fps),
            adapt: Adapt::new(Instant::now()),
            fps: limits.fps,
            cadence: limits.fps,
            window: Window::new(Instant::now()),
            blocked: None,
            unsettled: None,
            keyframes: Keyframes::default(),
            bitrate_changed: Instant::now(),
            epoch: Instant::now(),
        };
        let running = Running::new();
        std::thread::Builder::new()
            .name("captura-de-video".into())
            .spawn(move || {
                let _running = running;
                let reason = worker.run(rx);
                watcher.abort();
                tauri::async_runtime::block_on(origin.close());
                on_end(reason);
            })
            .map_err(|error| MediaError::failed(format!("Sem recursos para capturar. {error}")))?;

        let this = Arc::new(Self {
            messages: Mutex::new(tx),
            stats,
        });
        match started.await {
            Ok(Ok(size)) => Ok((this, size)),
            Ok(Err(error)) => Err(MediaError::failed(error)),
            Err(_) => Err(MediaError::cancelled(
                "A captura foi encerrada antes de começar.",
            )),
        }
    }
}

impl NativeSource for Video {
    fn attach(&self, output: NativeOutput, params: SendParams) {
        self.send(Message::Attach(output, params));
    }
    fn detach(&self, output: &NativeOutput) {
        self.send(Message::Detach(output.clone()));
    }
    fn request_keyframe(&self) {
        self.send(Message::Keyframe);
    }
    fn set_target_bitrate(&self, bps: u64) {
        self.send(Message::Target(bps));
    }
    fn stats(&self) -> serde_json::Value {
        self.stats.lock().unwrap().report()
    }
    fn set_preview(&self, output: Option<PreviewOutput>) {
        self.send(Message::Preview(output));
    }
}

#[derive(Default)]
struct Stats {
    codec: Option<Codec>,
    encoder: String,
    hardware: bool,
    zero_copy: bool,
    size: (u32, u32),
    frames: u64,
    keyframes: u64,
    bytes: u64,
    encode_time: Duration,
    recent: VecDeque<Instant>,
    target: u64,
    limit: Option<Limit>,
}

impl Stats {
    fn count(&mut self, unit: &Unit) {
        let now = Instant::now();
        self.frames += 1;
        self.keyframes += u64::from(unit.keyframe);
        self.bytes += unit.data.len() as u64;
        self.encode_time += unit.took;
        self.recent.push_back(now);
        self.expire(now);
    }

    fn expire(&mut self, now: Instant) {
        while self
            .recent
            .front()
            .is_some_and(|at| now - *at > Duration::from_secs(1))
        {
            self.recent.pop_front();
        }
    }

    /// Nomes de `RTCOutboundRtpStreamStats`.
    fn report(&mut self) -> serde_json::Value {
        self.expire(Instant::now());
        serde_json::json!({
            "mimeType": match self.codec {
                Some(Codec::Vp8) => "video/VP8",
                _ => "video/H264",
            },
            "encoderImplementation": self.encoder,
            "powerEfficientEncoder": self.hardware,
            "zeroCopy": self.zero_copy,
            "frameWidth": self.size.0,
            "frameHeight": self.size.1,
            "framesEncoded": self.frames,
            "framesSent": self.frames,
            "keyFramesEncoded": self.keyframes,
            "bytesSent": self.bytes,
            "totalEncodeTime": self.encode_time.as_secs_f64(),
            "framesPerSecond": self.recent.len(),
            "targetBitrate": self.target,
            "qualityLimitationReason": match self.limit {
                Some(Limit::Cpu) => "cpu",
                Some(Limit::Bandwidth) => "bandwidth",
                _ => "none",
            },
        })
    }
}

/// Para onde vai cada quadro codificado.
#[derive(Default)]
struct Sinks {
    output: Option<NativeOutput>,
    preview: Option<PreviewOutput>,
}

struct Frame {
    buffer: gst::Buffer,
    caps: gst::Caps,
    size: (u32, u32),
    crop: Option<Crop>,
    /// Está na memória da placa de vídeo.
    gpu: bool,
}

impl Frame {
    fn from_sample(sample: &gst::Sample) -> Option<Self> {
        let caps = sample.caps_owned()?;
        let buffer = sample.buffer_owned()?;
        let s = caps.structure(0)?;
        let size = (
            u32::try_from(s.get::<i32>("width").ok()?).ok()?,
            u32::try_from(s.get::<i32>("height").ok()?).ok()?,
        );
        let crop = buffer
            .meta::<gst_video::VideoCropMeta>()
            .map(|meta| meta.rect())
            .map(|(x, y, width, height)| Crop {
                x,
                y,
                width: width.min(size.0.saturating_sub(x)),
                height: height.min(size.1.saturating_sub(y)),
            })
            .filter(|c| c.width >= 16 && c.height >= 16 && (c.width, c.height) != size);
        let gpu = caps
            .features(0)
            .is_some_and(|f| f.contains("memory:DMABuf"));
        Some(Self {
            buffer,
            caps,
            size,
            crop,
            gpu,
        })
    }

    /// Tamanho do que será mostrado.
    fn area(&self) -> (u32, u32) {
        self.crop.map_or(self.size, |c| (c.width, c.height))
    }
}

/// Contagem usada nas decisões de adaptação.
struct Window {
    since: Instant,
    fresh: u32,
    skipped: u32,
}

impl Window {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            fresh: 0,
            skipped: 0,
        }
    }
}

struct Worker {
    messages: mpsc::Sender<Message>,
    origin: Arc<Origin>,
    limits: Limits,
    stats: Arc<Mutex<Stats>>,
    sinks: Arc<Mutex<Sinks>>,
    slot: Arc<Slot>,
    ready: Option<tokio::sync::oneshot::Sender<Result<(u32, u32), String>>>,
    opened: Instant,
    /// Quando chegou o último quadro.
    arrived: Instant,

    zero_copy: bool,
    capture: Option<Capture>,
    capture_generation: u32,
    encoder: Option<Encoder>,
    encoder_generation: u32,
    rejected: Vec<Kind>,

    frame: Option<Frame>,
    /// O quadro guardado ainda não foi enviado.
    fresh: bool,
    repeats: u32,
    last_push: Option<Instant>,

    params: Option<SendParams>,
    target: Option<u64>,
    pacer: Pacer,
    adapt: Adapt,
    /// Quadros por segundo permitidos agora.
    fps: f64,
    /// Quadros por segundo que a tela de fato produz em movimento.
    cadence: f64,
    window: Window,
    /// Desde quando há um quadro pronto esperando o encoder terminar.
    blocked: Option<Instant>,
    unsettled: Option<(Instant, (u32, u32), Option<Crop>)>,
    keyframes: Keyframes,
    bitrate_changed: Instant,
    epoch: Instant,
}

impl Worker {
    /// Devolve o motivo quando o fim não foi pedido pela página.
    fn run(mut self, messages: mpsc::Receiver<Message>) -> Option<String> {
        self.zero_copy = !self.origin.is_camera()
            && Kind::working(Codec::H264, true)
                .first()
                .is_some_and(Kind::zero_copy)
            && Capture::supports_zero_copy();
        if let Err(error) = self.open_capture() {
            return self.fail(error);
        }
        loop {
            let wait = self
                .next_wakeup()
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(500));
            let mut next = match messages.recv_timeout(wait) {
                Ok(message) => Some(message),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            };
            while let Some(message) = next {
                if let Message::Stop(reason) = message {
                    return reason;
                }
                if let Err(error) = self.handle(message) {
                    return self.fail(error);
                }
                next = messages.try_recv().ok();
            }
            if let Err(error) = self.tick(Instant::now()) {
                return self.fail(error);
            }
        }
    }

    fn fail(&mut self, error: String) -> Option<String> {
        eprintln!("[vídeo] {error}");
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(Err(error.clone()));
        }
        Some(error)
    }

    fn handle(&mut self, message: Message) -> Result<(), String> {
        match message {
            Message::Frame => {
                if let Some(frame) = self.slot.take().and_then(|s| Frame::from_sample(&s)) {
                    if let Some(ready) = self.ready.take() {
                        let _ = ready.send(Ok(fit(frame.area(), self.limits.size, 1.0)));
                    }
                    self.frame = Some(frame);
                    self.fresh = true;
                    self.arrived = Instant::now();
                }
            }
            Message::Encoded | Message::Stop(_) => {}
            Message::Attach(output, params) => {
                let resumed = params.active && !self.params.as_ref().is_some_and(|p| p.active);
                let moved = {
                    let mut sinks = self.sinks.lock().unwrap();
                    let moved = sinks.output.as_ref() != Some(&output);
                    sinks.output = Some(output);
                    moved
                };
                self.params = Some(params);
                if resumed || moved {
                    self.keyframes.want();
                }
                self.adapt_now(Instant::now());
            }
            Message::Detach(output) => {
                let mut sinks = self.sinks.lock().unwrap();
                if sinks.output.as_ref() == Some(&output) {
                    sinks.output = None;
                }
            }
            Message::Keyframe => self.keyframes.want(),
            Message::Target(bps) => {
                // Mais banda: deixa a tela parada voltar a ganhar nitidez.
                if self.target.is_some_and(|old| bps > old + old / 4) {
                    self.repeats = 0;
                }
                self.target = Some(bps);
            }
            Message::Preview(preview) => {
                if preview.is_some() {
                    self.keyframes.want();
                }
                self.sinks.lock().unwrap().preview = preview;
            }
            Message::CaptureFailed(generation, error) => {
                if generation == self.capture_generation {
                    self.capture_failed(error)?;
                }
            }
            Message::EncoderFailed(generation, error) => {
                if generation == self.encoder_generation {
                    self.encoder_failed(error)?;
                }
            }
        }
        Ok(())
    }

    fn tick(&mut self, now: Instant) -> Result<(), String> {
        match &*self.origin {
            Origin::Camera(_) if now - self.arrived > CAMERA_SILENCE => {
                self.capture_failed("ela não está enviando imagem".into())?;
            }
            Origin::Screen(portal) if self.ready.is_some() && now - self.opened > FIRST_FRAME => {
                // Sem quadros ainda, mas também sem erro: segue com o tamanho
                // informado pelo portal.
                let size = portal.size.unwrap_or((1920, 1080));
                if self.zero_copy {
                    self.capture_failed(
                        "nenhum quadro chegou pela memória da placa de vídeo".into(),
                    )?;
                } else if let Some(ready) = self.ready.take() {
                    let _ = ready.send(Ok(fit(size, self.limits.size, 1.0)));
                }
            }
            _ => {}
        }
        if now - self.window.since >= Duration::from_secs(1) {
            self.adapt_now(now);
        }
        let stalled = self
            .encoder
            .as_ref()
            .is_some_and(|encoder| encoder.backlog().1 > STALLED);
        if stalled {
            self.encoder_failed("parou de responder".into())?;
        }
        if self.due(now) {
            self.push(now)?;
        }
        self.apply_bitrate(now);
        Ok(())
    }

    fn watched(&self) -> bool {
        let sinks = self.sinks.lock().unwrap();
        self.params
            .as_ref()
            .is_some_and(|p| (p.active && sinks.output.is_some()) || sinks.preview.is_some())
    }

    /// Quando enviar o próximo quadro; `None` se não há o que enviar.
    fn push_at(&self) -> Option<Instant> {
        if self.frame.is_none() || !self.watched() {
            return None;
        }
        let Some(last) = self.last_push else {
            return Some(self.epoch);
        };
        Some(
            self.pacer
                .next(last, self.fresh, self.repeats, &self.keyframes),
        )
    }

    fn due(&mut self, now: Instant) -> bool {
        let Some(at) = self.push_at().filter(|at| now >= *at) else {
            return false;
        };
        // Encoder atrasado: guarda só o quadro mais novo em vez de formar fila.
        if self.encoder.as_ref().is_some_and(|e| e.backlog().0 >= 2) {
            if self.fresh {
                self.blocked.get_or_insert(at);
            }
            return false;
        }
        true
    }

    fn next_wakeup(&self) -> Instant {
        let now = Instant::now();
        let limit = now + Duration::from_millis(500);
        match self.push_at() {
            // Já passou da hora mas o encoder está ocupado: ele avisa ao terminar.
            Some(at) if at <= now => now + Duration::from_millis(20),
            Some(at) => at.min(limit),
            None => limit,
        }
    }

    fn push(&mut self, now: Instant) -> Result<(), String> {
        if !self.prepare_encoder(now)? {
            return Ok(());
        }
        let (Some(frame), Some(encoder)) = (&self.frame, &self.encoder) else {
            return Ok(());
        };
        if self.keyframes.is_due(now) {
            encoder.request_keyframe();
            self.keyframes.made(now);
        }
        if let Err(error) = encoder.push(&frame.buffer, media_time(now)) {
            return self.encoder_failed(error);
        }
        if let Some(since) = self.blocked.take() {
            self.window.skipped += ((now - since).as_secs_f64() * self.fps) as u32;
        }
        if self.fresh {
            self.fresh = false;
            self.repeats = 0;
            self.window.fresh += 1;
        } else {
            self.repeats = self.repeats.saturating_add(1);
        }
        self.last_push = Some(now);
        self.pacer.sent(now);
        Ok(())
    }

    // ------------------------------------------------------------ encoder

    /// Garante um encoder configurado para o quadro atual. Falso enquanto o
    /// tamanho da janela ainda está mudando.
    fn prepare_encoder(&mut self, now: Instant) -> Result<bool, String> {
        let (Some(frame), Some(params)) = (&self.frame, &self.params) else {
            return Ok(false);
        };
        let shrink = 1.0 / params.scale_down.unwrap_or(1.0).max(1.0);
        let wanted = Config {
            codec: if params.codec == "vp8" {
                Codec::Vp8
            } else {
                Codec::H264
            },
            input: frame.caps.clone(),
            size: frame.size,
            crop: frame.crop,
            output: fit(frame.area(), self.limits.size, shrink * self.adapt.scale()),
            fps: self.max_fps().round() as u32,
            high: params.high_profile,
        };
        if let Some(encoder) = &self.encoder {
            if encoder.config == wanted {
                self.unsettled = None;
                return Ok(true);
            }
            let same_input = encoder.config.input == wanted.input;
            if !same_input || encoder.config.crop != wanted.crop {
                let geometry = (wanted.size, wanted.crop);
                match self.unsettled {
                    Some((since, size, crop)) if (size, crop) == geometry => {
                        if now - since < SETTLE {
                            return Ok(same_input);
                        }
                    }
                    _ => {
                        self.unsettled = Some((now, geometry.0, geometry.1));
                        return Ok(same_input);
                    }
                }
            }
        }
        self.unsettled = None;
        self.build_encoder(wanted)
    }

    fn build_encoder(&mut self, config: Config) -> Result<bool, String> {
        let kbps = self.encoder_kbps();
        self.encoder = None;
        let mut last_error = String::from("nenhum encoder de vídeo instalado");
        for kind in Kind::working(config.codec, config.high) {
            if self.rejected.contains(&kind) {
                continue;
            }
            let gpu = self.frame.as_ref().is_some_and(|f| f.gpu);
            if gpu && !kind.zero_copy() {
                // Este encoder só lê memória comum: pede os quadros de novo.
                self.zero_copy = false;
                self.open_capture()?;
                return Ok(false);
            }
            self.encoder_generation += 1;
            let generation = self.encoder_generation;
            let sinks = self.sinks.clone();
            let stats = self.stats.clone();
            let done = self.messages.clone();
            let failed = self.messages.clone();
            let encoder = Encoder::new(
                &kind,
                config.clone(),
                kbps,
                move |unit| {
                    stats.lock().unwrap().count(&unit);
                    deliver(&sinks, unit);
                    let _ = done.send(Message::Encoded);
                },
                move |error| {
                    let _ = failed.send(Message::EncoderFailed(generation, error));
                },
            );
            match encoder {
                Ok(encoder) => {
                    let mut stats = self.stats.lock().unwrap();
                    stats.codec = Some(config.codec);
                    stats.encoder = kind.label();
                    stats.hardware = kind.hardware();
                    stats.zero_copy = gpu;
                    stats.size = config.output;
                    drop(stats);
                    self.encoder = Some(encoder);
                    self.bitrate_changed = Instant::now();
                    self.keyframes.made(Instant::now());
                    return Ok(true);
                }
                Err(error) => {
                    eprintln!("[vídeo] {}: {error}", kind.label());
                    last_error = format!("{}: {error}", kind.label());
                    self.rejected.push(kind);
                }
            }
        }
        Err(format!(
            "Não foi possível codificar o vídeo. {last_error}. \
             Instale os plugins do GStreamer (gst-plugins-bad e gst-plugins-ugly)."
        ))
    }

    fn encoder_failed(&mut self, error: String) -> Result<(), String> {
        let Some(encoder) = self.encoder.take() else {
            return Ok(());
        };
        eprintln!("[vídeo] {} falhou: {error}", encoder.kind.label());
        if self.frame.as_ref().is_some_and(|f| f.gpu) {
            // O mais provável é o formato da memória; tenta por memória comum
            // antes de desistir da placa de vídeo.
            self.zero_copy = false;
            drop(encoder);
            return self.open_capture();
        }
        self.rejected.push(encoder.kind.clone());
        self.keyframes.want();
        Ok(())
    }

    // ------------------------------------------------------------ captura

    fn open_capture(&mut self) -> Result<(), String> {
        self.capture = None;
        self.frame = None;
        self.fresh = false;
        self.slot.take();
        self.capture_generation += 1;
        let generation = self.capture_generation;
        let (source, remote) = match &*self.origin {
            Origin::Screen(portal) => {
                let remote =
                    tauri::async_runtime::block_on(portal.remote()).map_err(|e| e.message)?;
                (vec![screen_source(&remote, portal.node)?], Some(remote))
            }
            Origin::Camera(camera) => (camera.open(self.limits)?, None),
        };
        let failed = self.messages.clone();
        let arrived = self.messages.clone();
        let slot = self.slot.clone();
        self.opened = Instant::now();
        self.arrived = self.opened;
        self.capture = Some(Capture::open(
            source,
            remote,
            self.zero_copy,
            move |sample| {
                if slot.put(sample) {
                    let _ = arrived.send(Message::Frame);
                }
            },
            move |error| {
                let _ = failed.send(Message::CaptureFailed(generation, error));
            },
        )?);
        Ok(())
    }

    fn capture_failed(&mut self, error: String) -> Result<(), String> {
        if self.zero_copy && self.frame.is_none() {
            eprintln!("[vídeo] captura direta da placa de vídeo indisponível: {error}");
            self.zero_copy = false;
            return self.open_capture();
        }
        let camera = self.origin.is_camera();
        Err(match self.frame {
            Some(_) if camera => "A câmera foi desligada ou parou de responder.".into(),
            Some(_) => "A tela ou janela compartilhada não está mais disponível.".into(),
            None if camera => format!(
                "Não foi possível usar a câmera; talvez outro programa esteja com ela. {error}"
            ),
            None => format!("Não foi possível capturar a tela. {error}"),
        })
    }

    // ----------------------------------------------------------- adaptação

    fn max_fps(&self) -> f64 {
        let asked = self.params.as_ref().and_then(|p| p.max_framerate);
        asked
            .unwrap_or(self.limits.fps)
            .min(self.limits.fps)
            .max(1.0)
    }

    fn max_bitrate(&self) -> u64 {
        let asked = self.params.as_ref().and_then(|p| p.max_bitrate);
        asked.unwrap_or(4_000_000)
    }

    fn bitrate(&self) -> u64 {
        // Até a primeira estimativa, o mesmo ponto de partida do motor.
        self.target
            .unwrap_or(2_500_000)
            .min(self.max_bitrate())
            .max(150_000)
    }

    /// O encoder divide o bitrate por `max_fps` quadros. Um filme a 24 fps
    /// usaria menos da metade; aqui cada quadro recebe a parte que lhe cabe.
    fn encoder_kbps(&self) -> u32 {
        let spread = (self.max_fps() / self.cadence.max(1.0)).clamp(1.0, 2.5);
        (self.bitrate() as f64 * spread / 1000.0) as u32
    }

    fn adapt_now(&mut self, now: Instant) {
        let span = (now - self.window.since).as_secs_f64();
        let seen = f64::from(self.window.fresh + self.window.skipped);
        if span >= 0.9 {
            let rate = seen / span;
            // Só conta quando há movimento contínuo, não a tela parada.
            if rate >= 15.0 {
                self.cadence = if rate > self.cadence * 1.2 {
                    rate
                } else {
                    self.cadence * 0.6 + rate * 0.4
                };
            }
            let busy = if seen > 10.0 {
                f64::from(self.window.skipped) / seen
            } else {
                0.0
            };
            self.window = Window::new(now);
            self.adapt_to(now, busy);
            if debug() {
                self.log(rate);
            }
        } else {
            self.adapt_to(now, 0.0);
        }
    }

    fn adapt_to(&mut self, now: Instant, busy: f64) {
        let Some(params) = &self.params else { return };
        let detail = matches!(params.content_hint.as_str(), "detail" | "text");
        let area = self.frame.as_ref().map_or((1920, 1080), Frame::area);
        let full = fit(area, self.limits.size, 1.0);
        self.fps = self.adapt.update(
            now,
            full,
            self.max_fps(),
            self.bitrate(),
            self.max_bitrate(),
            detail,
            busy,
        );
        self.pacer.set_fps(self.fps);
        let mut stats = self.stats.lock().unwrap();
        stats.target = self.bitrate();
        stats.limit = Some(self.adapt.limit);
    }

    fn log(&self, rate: f64) {
        let mut stats = self.stats.lock().unwrap();
        stats.expire(Instant::now());
        let average = stats.encode_time.as_secs_f64() * 1000.0 / stats.frames.max(1) as f64;
        eprintln!(
            "[vídeo] {}x{} {} q/s ({rate:.0} da tela) {} {average:.1} ms/quadro, \
             alvo {} kbps, limite {:?}, memória {}",
            stats.size.0,
            stats.size.1,
            stats.recent.len(),
            stats.encoder,
            stats.target / 1000,
            stats.limit,
            if stats.zero_copy { "da placa" } else { "comum" },
        );
    }

    fn apply_bitrate(&mut self, now: Instant) {
        let kbps = self.encoder_kbps();
        let Some(encoder) = &mut self.encoder else {
            return;
        };
        let change = f64::from(kbps) / f64::from(encoder.kbps());
        let step = encoder.bitrate_step();
        let since = now - self.bitrate_changed;
        let margin = if encoder.kind.hardware() { 0.18 } else { 0.05 };
        let urgent = change < 0.75 && since > step / 4;
        if urgent || (since > step && (change < 1.0 - margin || change > 1.0 + margin)) {
            encoder.set_bitrate(kbps);
            self.bitrate_changed = now;
        }
    }
}

fn deliver(sinks: &Mutex<Sinks>, unit: Unit) {
    let (output, preview) = {
        let sinks = sinks.lock().unwrap();
        (sinks.output.clone(), sinks.preview.clone())
    };
    let codec = match unit.codec {
        Codec::H264 => CodecName::H264,
        Codec::Vp8 => CodecName::Vp8,
    };
    if let Some(preview) = preview {
        preview.send(codec, unit.keyframe, unit.timestamp_us, &unit.data);
    }
    if let Some(output) = output {
        output.send(Encoded {
            codec,
            keyframe: unit.keyframe,
            timestamp_us: unit.timestamp_us,
            data: unit.data,
        });
    }
}

/// Guarda só o quadro mais novo entre a captura e a thread de trabalho.
#[derive(Default)]
struct Slot {
    sample: Mutex<Option<gst::Sample>>,
    announced: AtomicBool,
}

impl Slot {
    /// Verdadeiro quando a thread de trabalho ainda não foi avisada.
    fn put(&self, sample: gst::Sample) -> bool {
        *self.sample.lock().unwrap() = Some(sample);
        !self.announced.swap(true, Ordering::AcqRel)
    }

    fn take(&self) -> Option<gst::Sample> {
        self.announced.store(false, Ordering::Release);
        self.sample.lock().unwrap().take()
    }
}

struct Capture {
    pipeline: gst::Pipeline,
    // Fechada só depois do pipeline: o PipeWire identifica a conexão pelo número.
    _remote: Option<OwnedFd>,
}

fn screen_source(remote: &OwnedFd, node: u32) -> Result<gst::Element, String> {
    let properties = [
        ("fd", &*remote.as_raw_fd().to_string()),
        ("path", &*node.to_string()),
        ("do-timestamp", "true"),
    ];
    make("pipewiresrc", &properties).map_err(|_| {
        "Falta o plugin do PipeWire para o GStreamer (pacote gstreamer1.0-pipewire \
         ou gst-plugin-pipewire)."
            .to_string()
    })
}

impl Capture {
    /// O elemento do PipeWire negocia quadros da placa de vídeo com o formato
    /// atual do GStreamer a partir da versão 1.2.
    fn supports_zero_copy() -> bool {
        if std::env::var_os("GETSCREENSHARE_NO_DMABUF").is_some() {
            return false;
        }
        let Some(plugin) = gst::Registry::get().find_plugin("pipewire") else {
            return false;
        };
        let version = plugin.version();
        let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
        (parts.next().unwrap_or(0), parts.next().unwrap_or(0)) >= (1, 2)
    }

    fn open(
        mut chain: Vec<gst::Element>,
        remote: Option<OwnedFd>,
        zero_copy: bool,
        on_frame: impl Fn(gst::Sample) + Send + Sync + 'static,
        on_error: impl Fn(String) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let mut caps = gst::Caps::new_empty();
        {
            let caps = caps.make_mut();
            if zero_copy {
                for (s, features) in gpu_formats()?.iter_with_features() {
                    if features.contains("memory:DMABuf") {
                        caps.append_structure_full(s.to_owned(), Some(features.to_owned()));
                    }
                }
            }
            caps.append(gst::Caps::new_empty_simple("video/x-raw"));
        }
        let sink = gst_app::AppSink::builder()
            .caps(&caps)
            .sync(false)
            .async_(false)
            .max_buffers(1)
            .drop(true)
            .enable_last_sample(false)
            .build();
        let source = chain[0].clone();
        let mut inspected = false;
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let mut sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if !inspected {
                        inspected = true;
                        sample = without_borrowed_memory(&source, sample);
                    }
                    on_frame(sample);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );

        let pipeline = gst::Pipeline::new();
        chain.push(sink.upcast());
        pipeline
            .add_many(&chain)
            .and_then(|_| gst::Element::link_many(&chain))
            .map_err(|_| "não foi possível montar a captura".to_string())?;
        let bus = pipeline.bus().ok_or("pipeline sem barramento")?;
        bus.set_sync_handler(move |_, message| {
            match message.view() {
                gst::MessageView::Error(error) => on_error(describe(error)),
                gst::MessageView::Eos(_) => on_error("o sistema encerrou a captura".into()),
                _ => {}
            }
            gst::BusSyncReply::Drop
        });
        let this = Self {
            pipeline,
            _remote: remote,
        };
        this.pipeline
            .set_state(gst::State::Playing)
            .map_err(|_| "o sistema recusou a captura".to_string())?;
        Ok(this)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(bus) = self.pipeline.bus() {
            bus.unset_sync_handler();
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// Os compositores entregam um descritor de memória, que continua válido depois
/// que eles somem. Quem entrega só um endereço pode levar a memória embora no
/// meio da leitura; aí o elemento passa a copiar cada quadro antes de soltá-lo.
fn without_borrowed_memory(source: &gst::Element, sample: gst::Sample) -> gst::Sample {
    let Some(buffer) = sample.buffer() else {
        return sample;
    };
    if !buffer.iter_memories().any(|m| m.is_type("SystemMemory")) {
        return sample;
    }
    if source.has_property("always-copy") {
        source.set_property("always-copy", true);
    }
    match buffer.copy_deep() {
        Ok(copy) => gst::Sample::builder()
            .buffer(&copy)
            .caps_if_some(sample.caps_owned().as_ref())
            .build(),
        Err(_) => sample,
    }
}

/// Formatos que a placa de vídeo lê sem cópia.
fn gpu_formats() -> Result<gst::Caps, String> {
    let element = make("vapostproc", &[])?;
    let _ = element.set_state(gst::State::Ready);
    let caps = element
        .static_pad("sink")
        .map(|pad| pad.query_caps(None))
        .unwrap_or_else(gst::Caps::new_empty);
    let _ = element.set_state(gst::State::Null);
    Ok(caps)
}
