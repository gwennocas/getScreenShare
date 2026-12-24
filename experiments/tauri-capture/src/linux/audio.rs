//! Áudio do computador: soma o que os programas tocam, menos o Discord e o
//! próprio getScreenShare, e envia em Opus estéreo direto ao motor WebRTC.
//!
//! Em vez de gravar a saída de som, o app abre uma entrada no PipeWire e liga
//! nela cada programa permitido. O que não é ligado não entra na transmissão.

use super::{encoder::make, media_time, MediaError, Running};
use gstreamer as gst;
use gstreamer_app as gst_app;
use pipewire as pw;

use gst::prelude::*;
use pw::{
    properties::properties,
    spa::{
        param::audio::{AudioFormat, AudioInfoRaw},
        utils::dict::DictRef,
    },
    types::ObjectType,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};
use tauri_plugin_webrtc::{CodecName, Encoded, NativeOutput, NativeSource, SendParams};

const RATE: u32 = 48_000;
/// 20 ms estéreo, o tamanho de um pacote Opus.
const BLOCK: usize = 960 * 2;
const BLOCK_TIME: Duration = Duration::from_millis(20);
const BITRATE: u32 = 160_000;

/// Programas de voz que nunca entram na transmissão: quem está na chamada
/// ouviria a si mesmo.
const VOICE_APPS: [&str; 8] = [
    "discord", "vesktop", "webcord", "legcord", "armcord", "equibop", "goofcord", "dorion",
];

struct Stop;

pub struct SystemAudio {
    stop: pw::channel::Sender<Stop>,
    sink: Arc<Mutex<Sink>>,
}

#[derive(Default)]
struct Sink {
    output: Option<NativeOutput>,
    active: bool,
    packets: u64,
    bytes: u64,
}

impl SystemAudio {
    /// `on_end` só é chamado se a captura terminar sem ninguém pedir.
    pub async fn start(
        on_end: impl FnOnce(String) + Send + 'static,
    ) -> Result<Arc<Self>, MediaError> {
        let sink = Arc::new(Mutex::new(Sink::default()));
        let (stop, stopped) = pw::channel::channel();
        let (samples, received) = mpsc::channel();
        let (ready, started) = tokio::sync::oneshot::channel();

        let packets = sink.clone();
        let opus = Opus::new(move |timestamp_us, data| {
            let output = {
                let mut sink = packets.lock().unwrap();
                if !sink.active {
                    return;
                }
                sink.packets += 1;
                sink.bytes += data.len() as u64;
                sink.output.clone()
            };
            if let Some(output) = output {
                output.send(Encoded {
                    codec: CodecName::Opus,
                    keyframe: true,
                    timestamp_us,
                    data,
                });
            }
        })
        .map_err(MediaError::failed)?;
        let (encoding, capturing) = (Running::new(), Running::new());
        std::thread::Builder::new()
            .name("audio-opus".into())
            .spawn(move || {
                let _running = encoding;
                pump(received, |block| opus.push(block));
                drop(opus);
            })
            .map_err(|error| MediaError::failed(error.to_string()))?;
        std::thread::Builder::new()
            .name("audio-pipewire".into())
            .spawn(move || {
                let _running = capturing;
                let ready = Rc::new(RefCell::new(Some(ready)));
                let result = capture(stopped, samples, ready.clone());
                let waiting = ready.borrow_mut().take();
                match (result, waiting) {
                    (Err(error), Some(ready)) => {
                        let _ = ready.send(Err(error));
                    }
                    (Err(error), None) => on_end(error),
                    (Ok(()), _) => {}
                }
            })
            .map_err(|error| MediaError::failed(error.to_string()))?;

        match started.await {
            Ok(Ok(())) => Ok(Arc::new(Self { stop, sink })),
            Ok(Err(error)) => Err(MediaError::failed(error)),
            Err(_) => Err(MediaError::failed("A captura de áudio não respondeu.")),
        }
    }

    pub fn stop(&self) {
        let _ = self.stop.send(Stop);
    }
}

impl Drop for SystemAudio {
    fn drop(&mut self) {
        self.stop();
    }
}

impl NativeSource for SystemAudio {
    fn attach(&self, output: NativeOutput, params: SendParams) {
        let mut sink = self.sink.lock().unwrap();
        sink.output = Some(output);
        sink.active = params.active;
    }
    fn detach(&self, output: &NativeOutput) {
        let mut sink = self.sink.lock().unwrap();
        if sink.output.as_ref() == Some(output) {
            sink.output = None;
        }
    }
    fn request_keyframe(&self) {}
    fn set_target_bitrate(&self, _bps: u64) {}
    fn stats(&self) -> serde_json::Value {
        let sink = self.sink.lock().unwrap();
        serde_json::json!({
            "mimeType": "audio/opus",
            "sdpFmtpLine": "stereo=1",
            "bytesSent": sink.bytes,
            "packetsSent": sink.packets,
            "targetBitrate": BITRATE,
        })
    }
}

// ------------------------------------------------------------------ pacotes

/// Junta o áudio em blocos de 20 ms e cobre com silêncio quando o PipeWire para
/// de entregar, para o som não ficar para trás da imagem.
fn pump(samples: mpsc::Receiver<Vec<f32>>, mut send: impl FnMut(Vec<f32>) -> bool) {
    let mut pending: Vec<f32> = Vec::with_capacity(BLOCK * 4);
    let mut silent_at = Instant::now() + BLOCK_TIME * 3;
    loop {
        let wait = silent_at.saturating_duration_since(Instant::now());
        match samples.recv_timeout(wait) {
            Ok(block) => {
                pending.extend(block);
                silent_at = Instant::now() + BLOCK_TIME * 3;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                pending.resize(pending.len().next_multiple_of(BLOCK).max(BLOCK), 0.0);
                silent_at += BLOCK_TIME;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        // Atraso acumulado (computador travou): fica com o mais recente.
        if pending.len() > BLOCK * 10 {
            let excess = (pending.len() - BLOCK * 2) / 2 * 2;
            pending.drain(..excess);
        }
        while pending.len() >= BLOCK {
            let rest = pending.split_off(BLOCK);
            if !send(std::mem::replace(&mut pending, rest)) {
                return;
            }
        }
    }
}

struct Opus {
    pipeline: gst::Pipeline,
    source: gst_app::AppSrc,
    blocks: std::cell::Cell<u64>,
}

impl Opus {
    fn new(mut on_packet: impl FnMut(u64, Vec<u8>) + Send + 'static) -> Result<Self, String> {
        let caps = gst::Caps::builder("audio/x-raw")
            .field("format", "S16LE")
            .field("layout", "interleaved")
            .field("rate", RATE as i32)
            .field("channels", 2i32)
            .field("channel-mask", gst::Bitmask::new(3))
            .build();
        let source = gst_app::AppSrc::builder()
            .caps(&caps)
            .format(gst::Format::Time)
            .is_live(true)
            .build();
        let encoder = make(
            "opusenc",
            &[
                ("bitrate", &BITRATE.to_string()),
                ("bitrate-type", "constrained-vbr"),
                ("audio-type", "generic"),
                ("bandwidth", "fullband"),
                ("frame-size", "20"),
                ("complexity", "8"),
            ],
        )?;
        let packets = gst_app::AppSink::builder()
            .sync(false)
            .async_(false)
            .enable_last_sample(false)
            .build();
        let mut sent = 0u64;
        let mut start = None;
        packets.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |appsink| {
                    let sample = appsink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let start = *start.get_or_insert_with(|| media_time(Instant::now()));
                    let timestamp_us =
                        start.as_micros() as u64 + sent * BLOCK_TIME.as_micros() as u64;
                    sent += 1;
                    if let Some(map) = sample.buffer().and_then(|b| b.map_readable().ok()) {
                        on_packet(timestamp_us, map.to_vec());
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let pipeline = gst::Pipeline::new();
        let chain = [source.upcast_ref(), &encoder, packets.upcast_ref()];
        pipeline
            .add_many(chain)
            .and_then(|_| gst::Element::link_many(chain))
            .map_err(|_| "Não foi possível montar o encoder de áudio.".to_string())?;
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|_| "O encoder de áudio não iniciou.".to_string())?;
        Ok(Self {
            pipeline,
            source,
            blocks: Default::default(),
        })
    }

    fn push(&self, block: Vec<f32>) -> bool {
        let mut bytes = Vec::with_capacity(block.len() * 2);
        for sample in block {
            let sample = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        let n = self.blocks.get();
        self.blocks.set(n + 1);
        let mut buffer = gst::Buffer::from_slice(bytes);
        {
            let buffer = buffer.make_mut();
            buffer.set_pts(gst::ClockTime::from_mseconds(n * 20));
            buffer.set_duration(gst::ClockTime::from_mseconds(20));
        }
        self.source.push_buffer(buffer).is_ok()
    }
}

impl Drop for Opus {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

// ----------------------------------------------------------------- PipeWire

/// O que interessa do grafo do PipeWire.
#[derive(Default)]
struct Graph {
    /// Programas tocando som e se podem entrar na transmissão.
    programs: HashMap<u32, bool>,
    ports: HashMap<u32, Port>,
    links: HashMap<(u32, u32), pw::link::Link>,
    /// O nó da nossa captura.
    ours: Option<u32>,
}

struct Port {
    node: u32,
    input: bool,
    channel: String,
}

impl Graph {
    /// Pares (saída do programa, entrada nossa) que devem estar ligados.
    fn wanted(&self) -> Vec<(u32, u32)> {
        let Some(ours) = self.ours else {
            return Vec::new();
        };
        let inputs: Vec<_> = self
            .ports
            .iter()
            .filter(|(_, p)| p.node == ours && p.input)
            .collect();
        let mut pairs = Vec::new();
        for (id, port) in &self.ports {
            if port.input || self.programs.get(&port.node) != Some(&true) {
                continue;
            }
            for side in sides(&port.channel) {
                if let Some((input, _)) = inputs.iter().find(|(_, p)| p.channel == *side) {
                    pairs.push((*id, **input));
                }
            }
        }
        pairs
    }
}

/// Em quais lados do estéreo um canal deve soar.
fn sides(channel: &str) -> &'static [&'static str] {
    match channel {
        "FL" | "SL" | "RL" | "FLC" | "TFL" | "TRL" | "AUX0" => &["FL"],
        "FR" | "SR" | "RR" | "FRC" | "TFR" | "TRR" | "AUX1" => &["FR"],
        // Graves separados somados ao estéreo distorcem.
        "LFE" | "LFE2" => &[],
        channel if channel.starts_with("AUX") => &[],
        _ => &["FL", "FR"],
    }
}

type Ready = Rc<RefCell<Option<tokio::sync::oneshot::Sender<Result<(), String>>>>>;

fn capture(
    stopped: pw::channel::Receiver<Stop>,
    samples: mpsc::Sender<Vec<f32>>,
    ready: Ready,
) -> Result<(), String> {
    let unavailable = |_| {
        "O áudio do computador precisa do PipeWire em execução, com pipewire-pulse e \
         WirePlumber."
            .to_string()
    };
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None).map_err(unavailable)?;
    let context = pw::context::ContextRc::new(&main_loop, None).map_err(unavailable)?;
    let core = context.connect_rc(None).map_err(unavailable)?;
    let registry = core.get_registry_rc().map_err(unavailable)?;
    let failure: Rc<RefCell<Option<String>>> = Default::default();

    let quit = main_loop.clone();
    let _stopped = stopped.attach(main_loop.loop_(), move |Stop| quit.quit());

    let quit = main_loop.clone();
    let failed = failure.clone();
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _seq, _res, message| {
            // Um link recusado (o programa fechou no meio) não é o fim.
            if id == pw::core::PW_ID_CORE {
                *failed.borrow_mut() = Some(format!("O PipeWire encerrou a captura. {message}"));
                quit.quit();
            }
        })
        .register();

    let graph: Rc<RefCell<Graph>> = Default::default();
    let relink = {
        let graph = graph.clone();
        let core = core.clone();
        Rc::new(move || {
            let mut graph = graph.borrow_mut();
            for (output, input) in graph.wanted() {
                if graph.links.contains_key(&(output, input)) {
                    continue;
                }
                let link = core.create_object::<pw::link::Link>(
                    "link-factory",
                    &properties! {
                        "link.output.port" => output.to_string(),
                        "link.input.port" => input.to_string(),
                    },
                );
                if let Ok(link) = link {
                    graph.links.insert((output, input), link);
                }
            }
        })
    };

    // Mantém os ouvintes dos programas vivos enquanto eles existirem.
    type Watched = HashMap<u32, (pw::node::Node, pw::node::NodeListener)>;
    let watched: Rc<RefCell<Watched>> = Default::default();
    let _registry_listener = registry
        .add_listener_local()
        .global({
            let graph = graph.clone();
            let registry = registry.clone();
            let relink = relink.clone();
            let watched = watched.clone();
            move |global| {
                let Some(props) = global.props else { return };
                match global.type_ {
                    ObjectType::Node if props.get("media.class") == Some("Stream/Output/Audio") => {
                        // As propriedades completas só vêm na descrição do nó.
                        let Ok(node) = registry.bind::<pw::node::Node, _>(global) else {
                            return;
                        };
                        let id = global.id;
                        let graph = graph.clone();
                        let relink = relink.clone();
                        let listener = node
                            .add_listener_local()
                            .info(move |info| {
                                let Some(props) = info.props() else { return };
                                let allowed = allowed(props);
                                let before = graph.borrow_mut().programs.insert(id, allowed);
                                if before != Some(allowed) {
                                    relink();
                                }
                            })
                            .register();
                        watched.borrow_mut().insert(id, (node, listener));
                    }
                    ObjectType::Port => {
                        let Some(node) = props.get("node.id").and_then(|id| id.parse().ok()) else {
                            return;
                        };
                        graph.borrow_mut().ports.insert(
                            global.id,
                            Port {
                                node,
                                input: props.get("port.direction") == Some("in"),
                                channel: props.get("audio.channel").unwrap_or("MONO").into(),
                            },
                        );
                        relink();
                    }
                    _ => {}
                }
            }
        })
        .global_remove({
            let graph = graph.clone();
            let watched = watched.clone();
            move |id| {
                let mut graph = graph.borrow_mut();
                graph.programs.remove(&id);
                if graph.ports.remove(&id).is_some() {
                    graph
                        .links
                        .retain(|(output, input), _| *output != id && *input != id);
                }
                watched.borrow_mut().remove(&id);
            }
        })
        .register();

    let stream = pw::stream::StreamRc::new(
        core.clone(),
        "getscreenshare-audio",
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::NODE_NAME => "getscreenshare-audio",
            *pw::keys::NODE_DESCRIPTION => "getScreenShare (áudio da transmissão)",
            *pw::keys::NODE_LATENCY => "960/48000",
            // Quem escolhe o que entra é o app, não o gerenciador de sessão.
            *pw::keys::NODE_AUTOCONNECT => "false",
            // Continua rodando em silêncio quando nada toca.
            "node.want-driver" => "true",
            "node.always-process" => "true",
        },
    )
    .map_err(unavailable)?;
    let quit = main_loop.clone();
    let failed = failure.clone();
    let stop = main_loop.clone();
    let lost = failure.clone();
    let _stream_listener = stream
        .add_local_listener_with_user_data(())
        .state_changed({
            let graph = graph.clone();
            let relink = relink.clone();
            move |stream, _, _, new| match new {
                pw::stream::StreamState::Paused | pw::stream::StreamState::Streaming => {
                    graph.borrow_mut().ours = Some(stream.node_id());
                    relink();
                    if let Some(ready) = ready.borrow_mut().take() {
                        let _ = ready.send(Ok(()));
                    }
                }
                pw::stream::StreamState::Error(error) => {
                    *failed.borrow_mut() = Some(format!("A captura de áudio parou. {error}"));
                    quit.quit();
                }
                _ => {}
            }
        })
        .process(move |stream, _| {
            let mut listening = true;
            while let Some(mut buffer) = stream.dequeue_buffer() {
                let Some(data) = buffer.datas_mut().first_mut() else {
                    continue;
                };
                let (offset, size) = (data.chunk().offset() as usize, data.chunk().size() as usize);
                let Some(bytes) = data.data().and_then(|b| b.get(offset..offset + size)) else {
                    continue;
                };
                let block = bytes
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                    .collect();
                listening &= samples.send(block).is_ok();
            }
            if !listening {
                *lost.borrow_mut() = Some("O encoder de áudio parou.".into());
                stop.quit();
            }
        })
        .register()
        .map_err(unavailable)?;

    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::F32LE);
    info.set_rate(RATE);
    info.set_channels(2);
    let mut position = [0; pw::spa::sys::SPA_AUDIO_MAX_CHANNELS as usize];
    position[0] = pw::spa::sys::SPA_AUDIO_CHANNEL_FL;
    position[1] = pw::spa::sys::SPA_AUDIO_CHANNEL_FR;
    info.set_position(position);
    let format = pw::spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &pw::spa::pod::Value::Object(pw::spa::pod::Object {
            type_: pw::spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
            id: pw::spa::param::ParamType::EnumFormat.as_raw(),
            properties: info.into(),
        }),
    )
    .map_err(|_| "Formato de áudio inválido.".to_string())?
    .0
    .into_inner();
    let pod = pw::spa::pod::Pod::from_bytes(&format).ok_or("Formato de áudio inválido.")?;
    stream
        .connect(
            pw::spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::MAP_BUFFERS,
            &mut [pod],
        )
        .map_err(unavailable)?;

    main_loop.run();
    let error = failure.borrow_mut().take();
    error.map_or(Ok(()), Err)
}

// ------------------------------------------------------------ quem entra

fn allowed(props: &DictRef) -> bool {
    let pid = props
        .get("application.process.id")
        .and_then(|pid| pid.parse::<u32>().ok());
    // Filtros e retornos reproduzem o que os programas já tocam.
    if props.get("node.link-group").is_some() {
        return false;
    }
    let voice = [
        "application.name",
        "application.process.binary",
        "application.id",
        "pipewire.access.portal.app_id",
        "node.name",
    ]
    .iter()
    .filter_map(|key| props.get(key))
    .any(is_voice_app);
    !voice && !pid.is_some_and(|pid| is_ours(pid) || runs_voice_app(pid))
}

fn is_voice_app(name: &str) -> bool {
    let name = name.to_lowercase();
    // Nome que o Discord dá ao som da chamada.
    name == "webrtc voiceengine" || VOICE_APPS.iter().any(|app| name.contains(app))
}

/// O som das outras pessoas da sala é tocado por um processo filho do app.
fn is_ours(pid: u32) -> bool {
    let ours = std::process::id();
    let mut current = Some(pid);
    for _ in 0..8 {
        match current {
            Some(pid) if pid == ours => return true,
            Some(pid) if pid > 1 => current = parent(pid),
            _ => return false,
        }
    }
    false
}

/// Clientes do Discord que rodam no Electron do sistema se chamam "electron";
/// o nome verdadeiro só aparece na linha de comando.
fn runs_voice_app(pid: u32) -> bool {
    let command = |pid: u32| {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .map(|bytes| String::from_utf8_lossy(&bytes).to_lowercase())
            .unwrap_or_default()
    };
    let program = |pid: u32| std::fs::read_link(format!("/proc/{pid}/exe")).ok();
    let is_electron = |pid: u32| {
        program(pid).is_some_and(|exe| {
            exe.file_name()
                .is_some_and(|name| name.to_string_lossy().contains("electron"))
        })
    };
    if !is_electron(pid) {
        return false;
    }
    let mut current = Some(pid);
    while let Some(pid) = current.filter(|pid| is_electron(*pid)) {
        let command = command(pid);
        if VOICE_APPS.iter().any(|app| command.contains(app)) {
            return true;
        }
        current = parent(pid);
    }
    false
}

fn parent(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // O nome do processo vem entre parênteses e pode ter espaços.
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(entries: &[(&str, &str)]) -> pw::properties::PropertiesBox {
        let mut props = pw::properties::PropertiesBox::new();
        for (key, value) in entries {
            props.insert(*key, *value);
        }
        props
    }

    #[test]
    fn voice_chat_and_own_playback_stay_out() {
        let me = std::process::id().to_string();
        for blocked in [
            &[("application.process.binary", "Discord")][..],
            &[("application.name", "WEBRTC VoiceEngine")],
            &[("application.process.binary", "vesktop.bin")],
            &[("pipewire.access.portal.app_id", "com.discordapp.Discord")],
            &[
                ("application.name", "WebKit"),
                ("application.process.id", &me),
            ],
            &[("node.name", "filtro"), ("node.link-group", "loopback-1")],
        ] {
            assert!(!allowed(props(blocked).dict()), "{blocked:?}");
        }
        for heard in [
            &[
                ("application.name", "Firefox"),
                ("application.process.id", "1"),
            ][..],
            &[("application.name", "spotify")],
            &[],
        ] {
            assert!(allowed(props(heard).dict()), "{heard:?}");
        }
    }

    #[test]
    fn links_each_channel_to_its_side() {
        let port = |node, input, channel: &str| Port {
            node,
            input,
            channel: channel.into(),
        };
        let mut graph = Graph {
            ours: Some(1),
            ..Default::default()
        };
        graph.programs.extend([(2, true), (3, false), (4, true)]);
        graph.ports.extend([
            (10, port(1, true, "FL")),
            (11, port(1, true, "FR")),
            (20, port(2, false, "FL")),
            (21, port(2, false, "FR")),
            (30, port(3, false, "FL")),
            (40, port(4, false, "MONO")),
            (50, port(5, false, "FL")),
        ]);
        let mut pairs = graph.wanted();
        pairs.sort();
        assert_eq!(pairs, [(20, 10), (21, 11), (40, 10), (40, 11)]);
    }

    #[test]
    fn encodes_one_packet_per_block() {
        gst::init().unwrap();
        let (tx, packets) = mpsc::channel();
        let opus = Opus::new(move |at, data| {
            let _ = tx.send((at, data.len()));
        })
        .unwrap();
        for n in 0..25 {
            let tone = |i: usize| ((n * 960 + i / 2) as f32 * 0.05).sin() * 0.5;
            assert!(opus.push((0..BLOCK).map(tone).collect()));
        }
        let received: Vec<_> = (0..20)
            .map(|_| packets.recv_timeout(Duration::from_secs(2)).unwrap())
            .collect();
        assert!(received
            .iter()
            .enumerate()
            .all(|(n, p)| p.0 == n as u64 * 20_000));
        assert!(received[10..].iter().all(|p| p.1 > 60), "{received:?}");
    }

    /// Precisa do PipeWire em execução e de um programa tocando som:
    /// `cargo test -- --ignored captura_do_pipewire`.
    #[test]
    #[ignore]
    fn captura_do_pipewire() {
        let (stop, stopped) = pw::channel::channel();
        let (samples, received) = mpsc::channel();
        let (ready, _started) = tokio::sync::oneshot::channel();
        let worker = std::thread::spawn(move || {
            capture(stopped, samples, Rc::new(RefCell::new(Some(ready))))
        });
        std::thread::sleep(Duration::from_secs(2));
        let _ = stop.send(Stop);
        worker.join().unwrap().unwrap();
        let heard: Vec<f32> = received.iter().flatten().collect();
        let peak = heard.iter().fold(0f32, |peak, s| peak.max(s.abs()));
        println!("{} amostras, pico {peak}", heard.len());
        assert!(heard.len() > RATE as usize * 2, "{}", heard.len());
        assert!(peak > 0.01, "só silêncio");
    }

    #[test]
    fn silence_fills_gaps_and_blocks_stay_whole() {
        let (tx, rx) = mpsc::channel();
        let (out, blocks) = mpsc::channel();
        let worker = std::thread::spawn(move || pump(rx, |block| out.send(block).is_ok()));
        // 50 ms de som em pedaços irregulares, depois nada por 150 ms.
        for n in [700, 1300, 2800] {
            tx.send(vec![0.5; n]).unwrap();
        }
        std::thread::sleep(Duration::from_millis(200));
        drop(tx);
        worker.join().unwrap();
        let blocks: Vec<Vec<f32>> = blocks.iter().collect();
        assert!(blocks.iter().all(|b| b.len() == BLOCK));
        let heard: usize = blocks.iter().flatten().filter(|s| **s != 0.0).count();
        assert_eq!(heard, 4800);
        assert!((7..=11).contains(&blocks.len()), "{}", blocks.len());
    }
}
