//! Codificação de vídeo com GStreamer: VA-API (AMD/Intel) ou NVENC na placa de
//! vídeo e, sem elas, x264 ou OpenH264 no processador.

use gstreamer as gst;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use gst::prelude::*;
use std::{
    collections::{HashMap, VecDeque},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    H264,
    Vp8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Family {
    Va,
    Nvidia,
    X264,
    OpenH264,
    Vpx,
}

/// Um encoder instalado nesta máquina.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Kind {
    family: Family,
    factory: String,
}

impl Kind {
    pub fn hardware(&self) -> bool {
        matches!(self.family, Family::Va | Family::Nvidia)
    }

    /// O encoder lê os quadros direto da memória da placa de vídeo.
    pub fn zero_copy(&self) -> bool {
        self.family == Family::Va
    }

    pub fn label(&self) -> String {
        let name = match self.family {
            Family::Va => "VA-API",
            Family::Nvidia => "NVENC",
            Family::X264 => "x264",
            Family::OpenH264 => "OpenH264",
            Family::Vpx => "libvpx",
        };
        if self.hardware() {
            format!("{name} ({})", self.factory)
        } else {
            name.to_string()
        }
    }

    /// Encoders instalados para o codec, do melhor para o mais compatível.
    /// `GETSCREENSHARE_ENCODER` força um deles, para diagnóstico.
    pub fn installed(codec: Codec) -> Vec<Self> {
        let forced = std::env::var("GETSCREENSHARE_ENCODER").ok();
        let mut found = Vec::new();
        let mut add = |family, factory: &str| {
            let kind = Kind {
                family,
                factory: factory.to_string(),
            };
            if gst::ElementFactory::find(factory).is_some() && !found.contains(&kind) {
                found.push(kind);
            }
        };
        match codec {
            Codec::Vp8 => add(Family::Vpx, "vp8enc"),
            Codec::H264 => {
                add(Family::Va, "vah264enc");
                add(Family::Va, "vah264lpenc");
                // Com mais de uma placa, as outras têm o dispositivo no nome.
                for factory in gst::Registry::get().features_by_plugin("va") {
                    let name = factory.name();
                    if name.contains("h264") && name.ends_with("enc") {
                        add(Family::Va, &name);
                    }
                }
                add(Family::Nvidia, "nvh264enc");
                add(Family::X264, "x264enc");
                add(Family::OpenH264, "openh264enc");
            }
        }
        if let Some(forced) = forced.filter(|f| found.iter().any(|k| k.factory == *f)) {
            found.retain(|k| k.factory == forced);
        }
        found
    }

    /// Os que de fato codificam aqui: ter o driver não garante H.264 (algumas
    /// distribuições distribuem o Mesa sem ele). O resultado fica guardado.
    pub fn working(codec: Codec, high: bool) -> Vec<Self> {
        type Cache = Mutex<HashMap<(Kind, bool), bool>>;
        static TESTED: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
        let tested = TESTED.get_or_init(Default::default);
        Self::installed(codec)
            .into_iter()
            .filter(|kind| {
                let key = (kind.clone(), high);
                if let Some(ok) = tested.lock().unwrap().get(&key) {
                    return *ok;
                }
                let result = self_test(kind, codec, high);
                if let Err(error) = &result {
                    eprintln!("[vídeo] {} não funciona aqui: {error}", kind.label());
                }
                tested.lock().unwrap().insert(key, result.is_ok());
                result.is_ok()
            })
            .collect()
    }

    fn encodes(&self, codec: Codec) -> bool {
        (self.family == Family::Vpx) == (codec == Codec::Vp8)
    }
}

/// Região útil do quadro. O GNOME, por exemplo, entrega janelas dentro de um
/// quadro do tamanho do monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub codec: Codec,
    /// Formato dos quadros que entram.
    pub input: gst::Caps,
    pub size: (u32, u32),
    pub crop: Option<Crop>,
    pub output: (u32, u32),
    pub fps: u32,
    /// H.264 High (melhor compressão); sem ele, Constrained Baseline.
    pub high: bool,
}

/// Uma unidade codificada, pronta para a rede.
pub struct Unit {
    pub codec: Codec,
    pub keyframe: bool,
    pub timestamp_us: u64,
    pub data: Vec<u8>,
    pub took: Duration,
}

pub struct Encoder {
    pub kind: Kind,
    pub config: Config,
    pipeline: gst::Pipeline,
    source: gst_app::AppSrc,
    encoder: gst::Element,
    pending: Pending,
    kbps: u32,
}

/// Quadros entregues ao encoder que ainda não saíram.
type Pending = Arc<Mutex<VecDeque<(gst::ClockTime, Instant)>>>;

impl Encoder {
    pub fn new(
        kind: &Kind,
        config: Config,
        kbps: u32,
        on_unit: impl Fn(Unit) + Send + Sync + 'static,
        on_error: impl Fn(String) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        if !kind.encodes(config.codec) {
            return Err("codec diferente do negociado".into());
        }
        let pipeline = gst::Pipeline::new();
        let mut input = config.input.clone();
        for s in input.make_mut().iter_mut() {
            // Telas anunciam taxa variável; o controle de bitrate precisa de uma.
            s.set("framerate", gst::Fraction::new(config.fps as i32, 1));
            s.remove_field("max-framerate");
        }
        let source = gst_app::AppSrc::builder()
            .caps(&input)
            .format(gst::Format::Time)
            .stream_type(gst_app::AppStreamType::Stream)
            .is_live(true)
            .block(false)
            .build();

        let (width, height) = config.output;
        let raw = |features: Option<&str>, format: &str| {
            let caps = gst::Caps::builder("video/x-raw")
                .field("format", format)
                .field("width", width as i32)
                .field("height", height as i32)
                .field("pixel-aspect-ratio", gst::Fraction::new(1, 1));
            match features {
                Some(features) => caps.features([features]).build(),
                None => caps.field("colorimetry", "bt709").build(),
            }
        };

        let mut chain: Vec<gst::Element> = vec![source.clone().upcast()];
        if kind.family == Family::Va {
            // Corta, redimensiona e converte na placa de vídeo.
            chain.push(make("vapostproc", &[("scale-method", "hq")])?);
            chain.push(caps_filter(&raw(Some("memory:VAMemory"), "NV12"))?);
        } else {
            if let Some(crop) = config.crop {
                chain.push(make(
                    "videocrop",
                    &[
                        ("left", &crop.x.to_string()),
                        ("top", &crop.y.to_string()),
                        ("right", &(config.size.0 - crop.x - crop.width).to_string()),
                        (
                            "bottom",
                            &(config.size.1 - crop.y - crop.height).to_string(),
                        ),
                    ],
                )?);
            }
            let threads = (cpus() / 2).clamp(1, 4).to_string();
            let convert = [("n-threads", threads.as_str())];
            // O elemento combinado só existe a partir do GStreamer 1.22.
            if gst::ElementFactory::find("videoconvertscale").is_some() {
                chain.push(make("videoconvertscale", &convert)?);
            } else {
                chain.push(make("videoscale", &convert)?);
                chain.push(make("videoconvert", &convert)?);
            }
            let format = if kind.family == Family::Nvidia {
                "NV12"
            } else {
                "I420"
            };
            chain.push(caps_filter(&raw(None, format))?);
        }

        let encoder = kind.element(config.fps, config.high)?;
        chain.push(encoder.clone());
        let output = match config.codec {
            Codec::Vp8 => gst::Caps::new_empty_simple("video/x-vp8"),
            Codec::H264 => {
                let profiles: &[&str] = if config.high {
                    &["high", "constrained-high", "main", "constrained-baseline"]
                } else {
                    &["constrained-baseline", "baseline"]
                };
                let stream = gst::Caps::builder("video/x-h264")
                    .field("stream-format", "byte-stream")
                    .field("alignment", "au")
                    .build();
                let mut wanted = stream.clone();
                wanted
                    .make_mut()
                    .set("profile", gst::List::new(profiles.iter().copied()));
                chain.push(caps_filter(&wanted)?);
                // Repete SPS/PPS em todo keyframe: quem entra no meio precisa.
                chain.push(make("h264parse", &[("config-interval", "-1")])?);
                stream
            }
        };

        let pending: Pending = Default::default();
        let sink = gst_app::AppSink::builder()
            .caps(&output)
            .sync(false)
            .async_(false)
            .enable_last_sample(false)
            .build();
        let waiting = pending.clone();
        let codec = config.codec;
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if let Some(unit) = unit(&sample, codec, &waiting) {
                        on_unit(unit);
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        chain.push(sink.upcast());

        pipeline
            .add_many(&chain)
            .and_then(|_| gst::Element::link_many(&chain))
            .map_err(|_| "não foi possível montar o encoder".to_string())?;
        let bus = pipeline.bus().ok_or("pipeline sem barramento")?;
        bus.set_sync_handler(move |_, message| {
            if let gst::MessageView::Error(error) = message.view() {
                on_error(describe(error));
            }
            gst::BusSyncReply::Drop
        });

        let mut this = Self {
            kind: kind.clone(),
            config,
            pipeline,
            source,
            encoder,
            pending,
            kbps: 0,
        };
        this.set_bitrate(kbps);
        this.pipeline
            .set_state(gst::State::Playing)
            .map_err(|_| format!("{} não iniciou", this.kind.label()))?;
        Ok(this)
    }

    /// Entrega um quadro. O conteúdo não é copiado.
    pub fn push(&self, frame: &gst::Buffer, timestamp: Duration) -> Result<(), String> {
        let pts = gst::ClockTime::from_nseconds(timestamp.as_nanos() as u64);
        let mut buffer = frame.copy();
        {
            let buffer = buffer.make_mut();
            buffer.set_pts(pts);
            buffer.set_dts(gst::ClockTime::NONE);
            buffer.set_duration(gst::ClockTime::NONE);
            buffer.unset_flags(gst::BufferFlags::DISCONT);
        }
        self.pending
            .lock()
            .unwrap()
            .push_back((pts, Instant::now()));
        self.source
            .push_buffer(buffer)
            .map(|_| ())
            .map_err(|error| format!("o encoder parou de receber quadros ({error})"))
    }

    /// Quadros ainda dentro do encoder e há quanto tempo o mais antigo espera.
    pub fn backlog(&self) -> (usize, Duration) {
        let pending = self.pending.lock().unwrap();
        let oldest = pending.front().map(|(_, at)| at.elapsed());
        (pending.len(), oldest.unwrap_or_default())
    }

    pub fn request_keyframe(&self) {
        let event = gst_video::UpstreamForceKeyUnitEvent::builder()
            .all_headers(true)
            .build();
        if let Some(pad) = self.encoder.static_pad("src") {
            pad.send_event(event);
        }
    }

    pub fn kbps(&self) -> u32 {
        self.kbps
    }

    pub fn set_bitrate(&mut self, kbps: u32) {
        let kbps = kbps.clamp(100, 100_000);
        if kbps == self.kbps {
            return;
        }
        self.kbps = kbps;
        let bps = (u64::from(kbps) * 1000).to_string();
        let encoder = &self.encoder;
        match self.kind.family {
            Family::Vpx => set(encoder, "target-bitrate", &bps),
            Family::OpenH264 => {
                set(encoder, "bitrate", &bps);
                set(
                    encoder,
                    "max-bitrate",
                    &(u64::from(kbps) * 1200).to_string(),
                );
            }
            Family::Va => {
                // Meio segundo de folga: um keyframe não engarrafa a rede.
                set(encoder, "cpb-size", &(kbps / 2 + 1).to_string());
                set(encoder, "bitrate", &kbps.to_string());
            }
            Family::Nvidia => {
                set(encoder, "vbv-buffer-size", &(kbps / 2).to_string());
                set(encoder, "bitrate", &kbps.to_string());
            }
            Family::X264 => set(encoder, "bitrate", &kbps.to_string()),
        }
    }

    /// Menor intervalo entre trocas de bitrate. No VA-API e no NVENC cada troca
    /// reinicia o encoder com um keyframe, então elas precisam ser raras.
    pub fn bitrate_step(&self) -> Duration {
        if self.kind.hardware() {
            Duration::from_millis(2500)
        } else {
            Duration::from_millis(250)
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if let Some(bus) = self.pipeline.bus() {
            bus.unset_sync_handler();
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl Kind {
    fn element(&self, fps: u32, high: bool) -> Result<gst::Element, String> {
        let gop = (fps * 60).to_string();
        let high = high.to_string();
        let threads = cpus().clamp(1, 8).to_string();
        match self.family {
            Family::Va => {
                let encoder = make(
                    &self.factory,
                    &[
                        // O padrão (CBR) completa com enchimento a tela parada.
                        ("rate-control", "vbr"),
                        ("target-percentage", "100"),
                        ("key-int-max", "1024"),
                        ("b-frames", "0"),
                        ("ref-frames", "1"),
                        ("cabac", &high),
                        ("dct8x8", &high),
                    ],
                )?;
                if !accepts(&encoder, "rate-control", "vbr") {
                    if !accepts(&encoder, "rate-control", "cbr") {
                        return Err("o driver não controla o bitrate".into());
                    }
                    set(&encoder, "rate-control", "cbr");
                }
                Ok(encoder)
            }
            Family::Nvidia => make(
                &self.factory,
                &[
                    // Nomes do elemento atual e do anterior ao GStreamer 1.24.
                    ("preset", "low-latency-hq"),
                    ("preset", "p4"),
                    ("tune", "ultra-low-latency"),
                    ("rate-control", "cbr"),
                    ("rc-mode", "cbr"),
                    ("zerolatency", "true"),
                    ("zero-reorder-delay", "true"),
                    ("bframes", "0"),
                    ("b-frames", "0"),
                    ("gop-size", "-1"),
                    ("repeat-sequence-header", "true"),
                ],
            ),
            Family::X264 => make(
                &self.factory,
                &[
                    ("tune", "zerolatency"),
                    (
                        "speed-preset",
                        if cpus() >= 6 {
                            "superfast"
                        } else {
                            "ultrafast"
                        },
                    ),
                    ("threads", &threads),
                    ("key-int-max", &gop),
                    ("vbv-buf-capacity", "400"),
                    ("dct8x8", &high),
                    // Um corte de cena vira blocos intra em vez de outro keyframe.
                    ("option-string", "scenecut=0"),
                ],
            ),
            Family::OpenH264 => make(
                &self.factory,
                &[
                    ("usage-type", "screen"),
                    ("rate-control", "bitrate"),
                    ("complexity", "low"),
                    ("multi-thread", &threads),
                    ("gop-size", &gop),
                    ("scene-change-detection", "false"),
                ],
            ),
            Family::Vpx => make(
                &self.factory,
                &[
                    ("deadline", "1"),
                    ("cpu-used", "12"),
                    // As threads esperam umas pelas outras girando; com todos os
                    // núcleos ocupados, mais threads deixam tudo mais lento.
                    ("threads", &(cpus() / 2).clamp(1, 4).to_string()),
                    ("end-usage", "cbr"),
                    ("lag-in-frames", "0"),
                    ("keyframe-max-dist", &gop),
                    ("static-threshold", "100"),
                    ("buffer-size", "600"),
                    ("buffer-initial-size", "300"),
                    ("buffer-optimal-size", "400"),
                    ("max-quantizer", "56"),
                    ("min-quantizer", "4"),
                ],
            ),
        }
    }
}

fn unit(sample: &gst::Sample, codec: Codec, pending: &Pending) -> Option<Unit> {
    let buffer = sample.buffer()?;
    // Alguns encoders deslocam os tempos; o segmento desfaz isso.
    let pts = sample
        .segment()?
        .downcast_ref::<gst::ClockTime>()?
        .to_running_time(buffer.pts()?)?;
    let took = {
        let mut pending = pending.lock().unwrap();
        let mut took = Duration::ZERO;
        while let Some((at, pushed)) = pending.front().copied() {
            if at > pts {
                break;
            }
            took = pushed.elapsed();
            pending.pop_front();
        }
        took
    };
    let map = buffer.map_readable().ok()?;
    let data = match codec {
        Codec::H264 => without_filler(&map),
        Codec::Vp8 => map.to_vec(),
    };
    Some(Unit {
        codec,
        keyframe: !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT),
        timestamp_us: pts.useconds(),
        data,
        took,
    })
}

/// Copia a unidade sem NALs de enchimento (tipo 12), que alguns drivers geram
/// para manter o bitrate com a tela parada.
fn without_filler(data: &[u8]) -> Vec<u8> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i + 2] > 1 {
            i += 3;
        } else if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let start = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            starts.push((start, data[i + 3] & 0x1f));
            i += 3;
        } else {
            i += 1;
        }
    }
    if !starts.iter().any(|(_, nal)| *nal == 12) {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len());
    for (n, (start, nal)) in starts.iter().enumerate() {
        let end = starts.get(n + 1).map_or(data.len(), |next| next.0);
        if *nal != 12 {
            out.extend_from_slice(&data[*start..end]);
        }
    }
    out
}

/// Codifica alguns quadros pequenos para saber se o encoder funciona aqui.
fn self_test(kind: &Kind, codec: Codec, high: bool) -> Result<(), String> {
    let (width, height) = (640u32, 360u32);
    let input = gst::Caps::builder("video/x-raw")
        .field("format", "BGRx")
        .field("width", width as i32)
        .field("height", height as i32)
        .build();
    let (tx, rx) = mpsc::channel();
    let failed = tx.clone();
    let encoder = Encoder::new(
        kind,
        Config {
            codec,
            input,
            size: (width, height),
            crop: None,
            output: (width, height),
            fps: 30,
            high,
        },
        1000,
        move |unit| {
            let _ = tx.send(Ok(unit.keyframe && !unit.data.is_empty()));
        },
        move |error| {
            let _ = failed.send(Err(error));
        },
    )?;
    for n in 0..3u64 {
        let frame = gst::Buffer::from_slice(vec![(n * 40) as u8; (width * height * 4) as usize]);
        encoder.push(&frame, Duration::from_millis(n * 33))?;
    }
    match rx.recv_timeout(Duration::from_secs(4)) {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err("o primeiro quadro não é um keyframe".into()),
        Ok(Err(error)) => Err(error),
        Err(_) => Err("não codificou nada em 4 segundos".into()),
    }
}

pub fn make(factory: &str, properties: &[(&str, &str)]) -> Result<gst::Element, String> {
    let element = gst::ElementFactory::make(factory)
        .build()
        .map_err(|_| format!("falta o elemento {factory} do GStreamer"))?;
    for (name, value) in properties {
        set(&element, name, value);
    }
    Ok(element)
}

/// Os nomes mudam entre versões do GStreamer: o que não existir é ignorado.
pub fn set(element: &gst::Element, name: &str, value: &str) {
    if let Some(value) = parse(element, name, value) {
        element.set_property_from_value(name, &value);
    }
}

fn accepts(element: &gst::Element, name: &str, value: &str) -> bool {
    parse(element, name, value).is_some()
}

fn parse(element: &gst::Element, name: &str, value: &str) -> Option<gst::glib::Value> {
    use gst::glib::{ParamSpecInt, ParamSpecUInt, Value};
    let spec = element.find_property(name)?;
    let value = Value::deserialize(value, spec.value_type()).ok()?;
    // Ajusta para a faixa aceita: um valor fora dela derrubaria o app.
    if let Some(range) = spec.downcast_ref::<ParamSpecUInt>() {
        let value: u32 = value.get().ok()?;
        return Some(value.clamp(range.minimum(), range.maximum()).to_value());
    }
    if let Some(range) = spec.downcast_ref::<ParamSpecInt>() {
        let value: i32 = value.get().ok()?;
        return Some(value.clamp(range.minimum(), range.maximum()).to_value());
    }
    Some(value)
}

pub fn caps_filter(caps: &gst::Caps) -> Result<gst::Element, String> {
    let filter = make("capsfilter", &[])?;
    filter.set_property("caps", caps);
    Ok(filter)
}

fn cpus() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get())
}

pub fn describe(error: &gst::message::Error) -> String {
    match error.debug() {
        Some(debug) => {
            let detail = debug.lines().last().unwrap_or_default().trim();
            format!("{} ({detail})", error.error())
        }
        None => error.error().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_only_filler_units() {
        let sps = [0, 0, 0, 1, 0x67, 0x64, 0, 0x1f];
        let slice = [0, 0, 1, 0x65, 0x88, 3, 4, 5];
        let filler = [0, 0, 1, 0x0c, 0xff, 0xff, 0x80];
        let clean = [&sps[..], &slice].concat();
        assert_eq!(without_filler(&clean), clean);
        assert_eq!(without_filler(&[&clean[..], &filler].concat()), clean);
        assert_eq!(without_filler(&[&sps[..], &filler, &slice].concat()), clean);
    }

    fn frame(width: u32, height: u32, n: u32) -> gst::Buffer {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let v = ((x + n * 8) / 32 + y / 32) % 2;
                pixels.extend_from_slice(&[(v * 200) as u8, (x % 256) as u8, (y % 256) as u8, 0]);
            }
        }
        gst::Buffer::from_slice(pixels)
    }

    fn encode(kind: &Kind, codec: Codec, high: bool) -> Vec<Unit> {
        let size = (1280, 720);
        let (tx, rx) = mpsc::channel();
        let mut encoder = Encoder::new(
            kind,
            Config {
                codec,
                input: gst::Caps::builder("video/x-raw")
                    .field("format", "BGRx")
                    .field("width", size.0 as i32)
                    .field("height", size.1 as i32)
                    .build(),
                size,
                crop: Some(Crop {
                    x: 100,
                    y: 50,
                    width: 640,
                    height: 360,
                }),
                output: (640, 360),
                fps: 30,
                high,
            },
            1500,
            move |unit| {
                let _ = tx.send(unit);
            },
            |error| panic!("{error}"),
        )
        .unwrap();
        let mut units = Vec::new();
        for n in 0..30 {
            if n == 20 {
                encoder.request_keyframe();
            }
            if n == 10 {
                encoder.set_bitrate(3000);
            }
            encoder
                .push(
                    &frame(size.0, size.1, n),
                    Duration::from_millis(u64::from(n) * 33),
                )
                .unwrap();
            units.push(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        }
        assert_eq!(encoder.backlog().0, 0);
        units
    }

    /// Roda com o que estiver instalado; nada a testar sem GStreamer completo.
    #[test]
    fn encodes_every_frame_and_keyframes_on_request() {
        gst::init().unwrap();
        for (codec, high) in [
            (Codec::H264, true),
            (Codec::H264, false),
            (Codec::Vp8, false),
        ] {
            for kind in Kind::working(codec, high) {
                let units = encode(&kind, codec, high);
                let keys: Vec<_> = (0..units.len()).filter(|i| units[*i].keyframe).collect();
                assert_eq!(keys, [0, 20], "{} high={high}", kind.label());
                for (n, unit) in units.iter().enumerate() {
                    assert_eq!(unit.timestamp_us, n as u64 * 33_000, "{}", kind.label());
                }
                if codec == Codec::H264 {
                    // SPS com o perfil certo no começo de cada keyframe.
                    let profile = units[20]
                        .data
                        .windows(5)
                        .find(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7)
                        .map(|w| w[4]);
                    if kind.family == Family::X264 {
                        assert_eq!(profile, Some(if high { 100 } else { 66 }));
                    } else {
                        assert!(profile.is_some(), "{}", kind.label());
                    }
                }
            }
        }
    }
}
