//! Mídia nativa do Linux: tela e áudio são capturados e codificados aqui e vão
//! direto ao motor WebRTC. A página só recebe o identificador de cada fonte.

mod audio;
mod capture;
pub mod desktop;
mod encoder;
mod pacing;
mod portal;

use audio::SystemAudio;
use capture::{Limits, ScreenShare};
use encoder::{Codec, Kind};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Condvar, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tauri_plugin_webrtc::WebrtcState;

/// Erro com o nome que a página espera de um `DOMException`.
#[derive(Debug, Clone, Serialize)]
pub struct MediaError {
    pub name: &'static str,
    pub message: String,
}

impl MediaError {
    fn cancelled(message: impl Into<String>) -> Self {
        Self::named("NotAllowedError", message)
    }
    fn not_found(message: impl Into<String>) -> Self {
        Self::named("NotFoundError", message)
    }
    fn not_supported(message: impl Into<String>) -> Self {
        Self::named("NotSupportedError", message)
    }
    fn failed(message: impl Into<String>) -> Self {
        Self::named("NotReadableError", message)
    }
    fn named(name: &'static str, message: impl Into<String>) -> Self {
        Self {
            name,
            message: message.into(),
        }
    }
}

/// Relógio único dos carimbos de tempo. Ao trocar de tela, o vídeo novo segue
/// de onde o anterior parou; se voltasse ao zero, a imagem de quem assiste
/// congelaria.
fn media_time(at: Instant) -> Duration {
    static START: OnceLock<Instant> = OnceLock::new();
    at.saturating_duration_since(*START.get_or_init(Instant::now))
}

/// `GETSCREENSHARE_DEBUG=1` escreve no terminal o que a transmissão está fazendo.
fn debug() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("GETSCREENSHARE_DEBUG").is_some())
}

/// Capturas que ainda não soltaram o PipeWire e a placa de vídeo.
static RUNNING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

struct Running;

impl Running {
    fn new() -> Self {
        *RUNNING.0.lock().unwrap() += 1;
        Self
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        *RUNNING.0.lock().unwrap() -= 1;
        RUNNING.1.notify_all();
    }
}

/// Fontes em uso, por identificador.
#[derive(Default)]
pub struct Media {
    screens: Mutex<HashMap<String, Arc<ScreenShare>>>,
    audio: Mutex<HashMap<String, Arc<SystemAudio>>>,
    next: AtomicU32,
}

impl Media {
    fn next_id(&self, kind: &str) -> String {
        format!("{kind}-{}", self.next.fetch_add(1, Ordering::Relaxed) + 1)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenOptions {
    max_width: Option<u32>,
    max_height: Option<u32>,
    frame_rate: Option<f64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Screen {
    id: String,
    width: u32,
    height: u32,
    frame_rate: f64,
    surface: &'static str,
    label: &'static str,
}

/// Prepara o GStreamer e descobre os encoders sem atrasar a primeira
/// transmissão.
pub fn warm_up() {
    std::thread::spawn(|| {
        if gstreamer::init().is_ok() {
            Kind::working(Codec::H264, true);
        }
    });
}

#[tauri::command]
pub async fn native_screen_start<R: Runtime>(
    app: AppHandle<R>,
    media: State<'_, Media>,
    options: ScreenOptions,
) -> Result<Screen, MediaError> {
    gstreamer::init()
        .map_err(|error| MediaError::not_supported(format!("O GStreamer não iniciou. {error}")))?;
    let cast = portal::Portal::open().await?;
    let window = cast.window;
    let fps = options.frame_rate.filter(|f| *f >= 1.0).unwrap_or(60.0);
    let limits = Limits {
        size: options
            .max_width
            .zip(options.max_height)
            .filter(|(w, h)| *w > 0 && *h > 0),
        fps,
    };
    let id = media.next_id("tela");
    let over = Arc::new(AtomicBool::new(false));
    let on_end = ended(&app, &id, &over);
    let (share, (width, height)) = ScreenShare::start(cast, limits, on_end).await?;
    app.state::<WebrtcState>()
        .register_source(&id, share.clone());
    media.screens.lock().unwrap().insert(id.clone(), share);
    release_if_over(&app, &id, &over);
    Ok(Screen {
        id,
        width,
        height,
        frame_rate: fps,
        surface: if window { "window" } else { "monitor" },
        label: if window {
            "Janela compartilhada"
        } else {
            "Tela compartilhada"
        },
    })
}

#[tauri::command]
pub async fn native_audio_start<R: Runtime>(
    app: AppHandle<R>,
    media: State<'_, Media>,
) -> Result<String, MediaError> {
    gstreamer::init()
        .map_err(|error| MediaError::not_supported(format!("O GStreamer não iniciou. {error}")))?;
    let id = media.next_id("audio");
    let over = Arc::new(AtomicBool::new(false));
    let on_end = ended(&app, &id, &over);
    let audio = SystemAudio::start(move |error| on_end(Some(error))).await?;
    app.state::<WebrtcState>()
        .register_source(&id, audio.clone());
    media.audio.lock().unwrap().insert(id.clone(), audio);
    release_if_over(&app, &id, &over);
    Ok(id)
}

/// O que fazer quando uma fonte termina sozinha: soltar tudo e avisar a página.
fn ended<R: Runtime>(
    app: &AppHandle<R>,
    id: &str,
    over: &Arc<AtomicBool>,
) -> impl FnOnce(Option<String>) + Send + 'static {
    let (app, id, over) = (app.clone(), id.to_owned(), over.clone());
    move |reason| {
        over.store(true, Ordering::SeqCst);
        release(&app, &id);
        let _ = app.emit(
            "native-source-ended",
            serde_json::json!({ "id": id, "error": reason }),
        );
    }
}

/// A fonte pode terminar antes de ser guardada; aí não haveria quem a soltasse.
fn release_if_over<R: Runtime>(app: &AppHandle<R>, id: &str, over: &AtomicBool) {
    if over.load(Ordering::SeqCst) {
        release(app, id);
    }
}

#[tauri::command]
pub fn native_source_stop<R: Runtime>(app: AppHandle<R>, id: String) {
    release(&app, &id);
}

fn release<R: Runtime>(app: &AppHandle<R>, id: &str) {
    app.state::<WebrtcState>().unregister_source(id);
    let media = app.state::<Media>();
    let screen = media.screens.lock().unwrap().remove(id);
    if let Some(screen) = screen {
        screen.stop();
    }
    let audio = media.audio.lock().unwrap().remove(id);
    if let Some(audio) = audio {
        audio.stop();
    }
}

/// Solta tudo antes de o processo acabar. Sair com o GStreamer no meio do
/// trabalho derrubaria o app em vez de fechá-lo.
pub fn shutdown<R: Runtime>(app: &AppHandle<R>) {
    release_all(app);
    let running = RUNNING.0.lock().unwrap();
    let _ = RUNNING
        .1
        .wait_timeout_while(running, Duration::from_millis(1500), |count| *count > 0);
}

/// Encerra todas as fontes; também quando a página recarrega.
pub fn release_all<R: Runtime>(app: &AppHandle<R>) {
    let media = app.state::<Media>();
    let ids: Vec<String> = {
        let screens = media.screens.lock().unwrap();
        let audio = media.audio.lock().unwrap();
        screens.keys().chain(audio.keys()).cloned().collect()
    };
    for id in ids {
        release(app, &id);
    }
}

/// Como o vídeo será codificado neste computador.
pub fn encoder_status() -> serde_json::Value {
    let kinds = if gstreamer::init().is_ok() {
        Kind::working(Codec::H264, true)
    } else {
        Vec::new()
    };
    let best = kinds.first();
    let hardware = best.is_some_and(Kind::hardware);
    serde_json::json!({
        "hardwareAcceleration": hardware,
        "videoEncode": match best {
            Some(kind) if kind.hardware() => "enabled",
            Some(_) => "software",
            None => "unavailable",
        },
        "encoder": best.map(Kind::label),
    })
}
