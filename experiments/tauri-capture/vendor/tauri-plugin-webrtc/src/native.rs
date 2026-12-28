//! getScreenShare: fontes nativas.
//!
//! Uma fonte nativa captura e codifica no Rust e entrega quadros prontos ao
//! motor, sem passar pela página. A página cria uma faixa que só a representa
//! e diz a qual sender ela pertence (`native_attach`).

use crate::{dom, CmdResult, WebrtcState};
use qrtc::{CodecName, EncodedFrame, Peer, TxId};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{Runtime, State, Webview};

/// O que o sender negociou e pediu. Chega de novo sempre que algo muda.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendParams {
    /// `h264`, `vp8` ou `opus`.
    pub codec: String,
    /// O perfil High foi negociado (só H.264).
    #[serde(default)]
    pub high_profile: bool,
    /// Falso quando ninguém assiste: a fonte pode parar de codificar.
    pub active: bool,
    pub max_bitrate: Option<u64>,
    pub max_framerate: Option<f64>,
    #[serde(default)]
    pub scale_down: Option<f64>,
    /// `motion`, `detail`, `text` ou vazio.
    #[serde(default)]
    pub content_hint: String,
}

/// Um quadro codificado pela fonte.
pub struct Encoded {
    pub codec: CodecName,
    pub keyframe: bool,
    pub timestamp_us: u64,
    pub data: Vec<u8>,
}

/// Implementada pelo app. Os métodos são chamados por threads do motor e não
/// devem bloquear.
pub trait NativeSource: Send + Sync + 'static {
    /// Começa (ou reconfigura) o envio para este destino.
    fn attach(&self, output: NativeOutput, params: SendParams);
    /// O sender trocou de faixa ou a conexão fechou. Ignore se `output` já não
    /// for o destino atual: numa reconexão, a conexão antiga pode fechar depois.
    fn detach(&self, output: &NativeOutput);
    fn request_keyframe(&self);
    /// Banda estimada para esta fonte, em bits por segundo.
    fn set_target_bitrate(&self, bps: u64);
    /// Campos extras para `getStats()`.
    fn stats(&self) -> serde_json::Value;
    /// Liga ou desliga a cópia dos quadros codificados para a prévia.
    fn set_preview(&self, _output: Option<PreviewOutput>) {}
}

/// Destino de uma fonte: um sender de uma conexão.
#[derive(Clone)]
pub struct NativeOutput {
    peer: Arc<dyn Peer>,
    tx: TxId,
}

impl PartialEq for NativeOutput {
    fn eq(&self, other: &Self) -> bool {
        self.tx == other.tx && Arc::ptr_eq(&self.peer, &other.peer)
    }
}

impl NativeOutput {
    pub fn send(&self, frame: Encoded) {
        let _ = self.peer.send_frame(EncodedFrame {
            tx: self.tx,
            codec: frame.codec,
            keyframe: frame.keyframe,
            timestamp_us: frame.timestamp_us,
            data: frame.data.into(),
        });
    }
}

/// Quadros codificados de volta para a página, no formato de `media_frame`.
#[derive(Clone)]
pub struct PreviewOutput(Channel<InvokeResponseBody>);

impl PreviewOutput {
    pub fn send(&self, codec: CodecName, keyframe: bool, timestamp_us: u64, data: &[u8]) {
        let mut buf = Vec::with_capacity(16 + data.len());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&[2, keyframe as u8, codec.wire_id(), 0]);
        buf.extend_from_slice(&timestamp_us.to_le_bytes());
        buf.extend_from_slice(data);
        let _ = self.0.send(InvokeResponseBody::Raw(buf));
    }
}

struct Route {
    source: Arc<dyn NativeSource>,
    output: NativeOutput,
    audio: bool,
    max: u64,
}

impl Route {
    fn detach(self) {
        self.source.detach(&self.output);
    }
}

/// Fontes ligadas a uma conexão. Compartilhado com o sink de eventos dela.
#[derive(Clone, Default)]
pub(crate) struct PeerRoutes(Arc<Mutex<HashMap<TxId, Route>>>);

/// Reserva para o áudio dentro da banda estimada.
const AUDIO_RESERVE: u64 = 170_000;

impl PeerRoutes {
    /// Devolve true quando o pedido era para uma fonte nativa.
    pub(crate) fn keyframe(&self, tx: TxId) -> bool {
        let source = self
            .0
            .lock()
            .unwrap()
            .get(&tx)
            .filter(|r| !r.audio)
            .map(|r| r.source.clone());
        match source {
            Some(s) => {
                s.request_keyframe();
                true
            }
            None => false,
        }
    }

    pub(crate) fn target_bitrate(&self, bps: u64) {
        let (video, reserve) = {
            let g = self.0.lock().unwrap();
            let video: Vec<_> = g
                .values()
                .filter(|r| !r.audio)
                .map(|r| r.source.clone())
                .collect();
            (
                video,
                g.values().filter(|r| r.audio).count() as u64 * AUDIO_RESERVE,
            )
        };
        let share = bps.saturating_sub(reserve) / video.len().max(1) as u64;
        for s in video {
            s.set_target_bitrate(share);
        }
    }

    pub(crate) fn detach_all(&self) {
        let routes = std::mem::take(&mut *self.0.lock().unwrap());
        routes.into_values().for_each(Route::detach);
    }

    /// Devolve a soma do que as fontes ligadas querem enviar.
    fn attach(&self, tx: TxId, route: Route) -> u64 {
        let (old, total) = {
            let mut g = self.0.lock().unwrap();
            let source = route.source.clone();
            let old = g
                .insert(tx, route)
                .filter(|o| !Arc::ptr_eq(&o.source, &source));
            (old, g.values().map(|r| r.max).sum())
        };
        if let Some(old) = old {
            old.detach();
        }
        total
    }

    fn detach(&self, tx: TxId) {
        let old = self.0.lock().unwrap().remove(&tx);
        if let Some(old) = old {
            old.detach();
        }
    }
}

/// Fontes criadas pelo app, por id.
#[derive(Default)]
pub(crate) struct Sources(Mutex<HashMap<String, Arc<dyn NativeSource>>>);

impl WebrtcState {
    /// Torna a fonte visível para a página com este id.
    pub fn register_source(&self, id: impl Into<String>, source: Arc<dyn NativeSource>) {
        self.sources.0.lock().unwrap().insert(id.into(), source);
    }

    pub fn unregister_source(&self, id: &str) {
        self.sources.0.lock().unwrap().remove(id);
    }

    fn source(&self, id: &str) -> CmdResult<Arc<dyn NativeSource>> {
        self.sources
            .0
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| dom("NotFoundError", format!("fonte nativa desconhecida: {id}")))
    }
}

#[tauri::command]
pub(crate) async fn native_attach<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, WebrtcState>,
    id: u32,
    tx: TxId,
    source: String,
    params: SendParams,
) -> CmdResult<()> {
    let src = state.source(&source)?;
    let (peer, routes) = state.peer_routes(webview.label(), id)?;
    let audio = params.codec == "opus";
    let max = params
        .max_bitrate
        .unwrap_or(if audio { AUDIO_RESERVE } else { 4_000_000 });
    let output = NativeOutput {
        peer: peer.clone(),
        tx,
    };
    let total = routes.attach(
        tx,
        Route {
            source: src.clone(),
            output: output.clone(),
            audio,
            max,
        },
    );
    // Folga para o estimador confirmar que o máximo cabe.
    peer.set_desired_bitrate(total + total / 5)?;
    src.attach(output, params);
    Ok(())
}

#[tauri::command]
pub(crate) async fn native_detach<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, WebrtcState>,
    id: u32,
    tx: TxId,
) -> CmdResult<()> {
    let (_, routes) = state.peer_routes(webview.label(), id)?;
    routes.detach(tx);
    Ok(())
}

#[tauri::command]
pub(crate) async fn native_stats(
    state: State<'_, WebrtcState>,
    source: String,
) -> CmdResult<serde_json::Value> {
    Ok(state.source(&source)?.stats())
}

#[tauri::command]
pub(crate) async fn native_preview(
    state: State<'_, WebrtcState>,
    source: String,
    enabled: bool,
    channel: Channel<InvokeResponseBody>,
) -> CmdResult<()> {
    let src = state.source(&source)?;
    src.set_preview(enabled.then(|| PreviewOutput(channel)));
    Ok(())
}
