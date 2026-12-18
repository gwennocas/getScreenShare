//! Conexão WebRTC (webrtc-rs 0.21) + teste de latência por data channel (ping/pong).
//! Mesma lógica serve para o sinalizador e para o código copia-e-cola: só muda
//! como as duas descrições (offer/answer) chegam até o outro lado.
use anyhow::{Result, anyhow};
use async_trait::async_trait;
use bytes::BytesMut;
use futures::FutureExt;
use std::net::UdpSocket;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc};
use webrtc::data_channel::{DataChannel, DataChannelEvent};
use webrtc::peer_connection::{
    MediaEngine, PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler,
    RTCConfigurationBuilder, RTCIceGatheringState, RTCIceServer, RTCPeerConnectionState,
    RTCSessionDescription, Registry, register_default_interceptors,
};
use webrtc::runtime::{Runtime, default_runtime};
use crate::video::{self, RxStats};
use rtc::media_stream::MediaStreamTrack;
use rtc::peer_connection::configuration::media_engine::MIME_TYPE_H264;
use rtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use rtc::rtp_transceiver::{RTCRtpTransceiverDirection, RTCRtpTransceiverInit};
use rtc::rtp_transceiver::rtp_sender::{RTCRtpCodingParameters, RTCRtpEncodingParameters, RtpCodecKind};
use webrtc::media_stream::track_local::{TrackLocal, static_sample::TrackLocalStaticSample};
use webrtc::media_stream::track_remote::TrackRemote;
use webrtc::rtp_transceiver::RtpSender;
use webrtc::media_stream::Track;

#[derive(Clone, Copy, PartialEq, clap::ValueEnum)]
pub enum VideoMode { None, Send, Recv }

pub type Pc = Arc<dyn PeerConnection>;

/// Estatísticas compartilhadas (RTT medido pelo ping/pong, em milissegundos).
#[derive(Default)]
pub struct Stats {
    pub rtt_ms: Mutex<Vec<f64>>,
}

impl Stats {
    pub fn report(&self) -> String {
        let mut v = self.rtt_ms.lock().unwrap().clone();
        if v.is_empty() {
            return "RTT: sem amostras".into();
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p = |q: f64| v[((v.len() - 1) as f64 * q) as usize];
        let avg = v.iter().sum::<f64>() / v.len() as f64;
        format!(
            "RTT data channel ({} amostras): min {:.2} ms | média {:.2} | p50 {:.2} | p95 {:.2} | máx {:.2}",
            v.len(), v[0], avg, p(0.5), p(0.95), v[v.len() - 1]
        )
    }
}

struct Handler {
    rt: Arc<dyn Runtime>,
    gathered: Arc<Notify>,
    state_tx: mpsc::UnboundedSender<RTCPeerConnectionState>,
    stats: Arc<Stats>,
    rx: Arc<RxStats>,
    epoch: Instant,
}

#[async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_gathering_state_change(&self, s: RTCIceGatheringState) {
        if s == RTCIceGatheringState::Complete {
            self.gathered.notify_one();
        }
    }
    async fn on_connection_state_change(&self, s: RTCPeerConnectionState) {
        let _ = self.state_tx.send(s);
    }
    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        let Some(ssrc) = track.ssrcs().await.first().copied() else { return };
        if track.kind().await != RtpCodecKind::Video { return; }
        println!("trilha de vídeo recebida");
        let pli = track.clone();
        self.rt.spawn(Box::pin(async move {
            // pede quadro-chave logo e a cada 3 s (como nos exemplos do webrtc-rs)
            loop {
                let r = pli.write_rtcp(vec![Box::new(PictureLossIndication { sender_ssrc: 0, media_ssrc: ssrc })]).await;
                if r.is_err() { break; }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }));
        self.rt.spawn(Box::pin(video::recv_loop(track, self.rx.clone())));
    }
    async fn on_data_channel(&self, dc: Arc<dyn DataChannel>) {
        let (stats, epoch) = (self.stats.clone(), self.epoch);
        // não pode bloquear aqui: o driver da conexão pararia
        self.rt.spawn(Box::pin(run_channel(dc, stats, epoch)));
    }
}

/// Cada lado manda "ping:<seq>:<t_ns>" a cada 200 ms e responde "pong" ao que recebe.
async fn run_channel(dc: Arc<dyn DataChannel>, stats: Arc<Stats>, epoch: Instant) {
    let mut open = false;
    let mut seq = 0u64;
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    loop {
        futures::select! {
            ev = dc.poll().fuse() => match ev {
                Some(DataChannelEvent::OnOpen) => { open = true; println!("data channel aberto"); }
                Some(DataChannelEvent::OnMessage(m)) => {
                    let s = String::from_utf8_lossy(&m.data).to_string();
                    if let Some(rest) = s.strip_prefix("ping:") {
                        let _ = dc.send_text(&format!("pong:{rest}")).await;
                    } else if let Some(rest) = s.strip_prefix("pong:") {
                        if let Some(t) = rest.split(':').nth(1).and_then(|t| t.parse::<u128>().ok()) {
                            let rtt = (epoch.elapsed().as_nanos().saturating_sub(t)) as f64 / 1e6;
                            stats.rtt_ms.lock().unwrap().push(rtt);
                        }
                    }
                }
                Some(DataChannelEvent::OnClose) | None => break,
                _ => {}
            },
            _ = tick.tick().fuse() => if open {
                seq += 1;
                let _ = dc.send_text(&format!("ping:{seq}:{}", epoch.elapsed().as_nanos())).await;
            }
        }
    }
    let _ = BytesMut::new();
}

pub struct Peer {
    pub pc: Pc,
    pub stats: Arc<Stats>,
    pub states: mpsc::UnboundedReceiver<RTCPeerConnectionState>,
    pub rx: Arc<RxStats>,
    video_tx: Option<(Arc<TrackLocalStaticSample>, Arc<dyn RtpSender>)>,
    gathered: Arc<Notify>,
    rt: Arc<dyn Runtime>,
    epoch: Instant,
}

/// IP local da interface "de saída" (truque do UDP connect: nenhum pacote é enviado).
fn local_ip() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("8.8.8.8:80").and_then(|_| s.local_addr()))
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into())
}

impl Peer {
    pub async fn new(bind_ip: Option<String>, stun: &str, vm: VideoMode) -> Result<Self> {
        let rt = default_runtime().ok_or_else(|| anyhow!("sem runtime"))?;
        let mut media = MediaEngine::default();
        media.register_default_codecs()?;
        if vm != VideoMode::None {
            media.register_codec(video::h264_codec(), RtpCodecKind::Video)?;
        }
        let registry = register_default_interceptors(Registry::new(), &mut media)?;
        let (state_tx, states) = mpsc::unbounded_channel();
        let gathered = Arc::new(Notify::new());
        let stats = Arc::new(Stats::default());
        let epoch = Instant::now();
        let rx = Arc::new(RxStats::default());
        let handler = Arc::new(Handler {
            rt: rt.clone(), gathered: gathered.clone(), state_tx, stats: stats.clone(), rx: rx.clone(), epoch,
        });
        let pc = PeerConnectionBuilder::new()
            .with_configuration(
                RTCConfigurationBuilder::new()
                    .with_ice_servers(vec![RTCIceServer { urls: vec![stun.to_owned()], ..Default::default() }])
                    .build(),
            )
            .with_media_engine(media)
            .with_interceptor_registry(registry)
            .with_handler(handler)
            .with_runtime(rt.clone())
            .with_udp_addrs(vec![format!("{}:0", bind_ip.unwrap_or_else(local_ip))])
            .build()
            .await?;
        let mut video_tx = None;
        match vm {
            VideoMode::Recv => {
                pc.add_transceiver_from_kind(RtpCodecKind::Video, Some(RTCRtpTransceiverInit {
                    direction: RTCRtpTransceiverDirection::Recvonly, ..Default::default()
                })).await?;
            }
            VideoMode::Send => {
                let codec = video::h264_codec().rtp_codec;
                let ssrc = rand_ssrc();
                let track = Arc::new(TrackLocalStaticSample::new(
                    Instant::now(),
                    MediaStreamTrack::new(
                        "probe-stream".into(), "probe-video".into(), "probe-video".into(),
                        RtpCodecKind::Video,
                        vec![RTCRtpEncodingParameters {
                            rtp_coding_parameters: RTCRtpCodingParameters { ssrc: Some(ssrc), ..Default::default() },
                            codec,
                            ..Default::default()
                        }],
                    ),
                )?);
                let sender = pc.add_track(track.clone() as Arc<dyn TrackLocal>).await?;
                video_tx = Some((track, sender));
            }
            VideoMode::None => {}
        }
        Ok(Self { pc: Arc::new(pc), stats, rx, video_tx, states, gathered, rt, epoch })
    }

    /// Lado que abre o data channel e gera a oferta (já com todos os candidatos ICE, sem trickle).
    pub async fn make_offer(&self) -> Result<RTCSessionDescription> {
        let dc = self.pc.create_data_channel("probe", None).await?;
        self.rt.spawn(Box::pin(run_channel(dc, self.stats.clone(), self.epoch)));
        let offer = self.pc.create_offer(None).await?;
        self.pc.set_local_description(offer).await?;
        self.local_complete().await
    }

    pub async fn make_answer(&self, offer: RTCSessionDescription) -> Result<RTCSessionDescription> {
        self.pc.set_remote_description(offer).await?;
        let answer = self.pc.create_answer(None).await?;
        self.pc.set_local_description(answer).await?;
        self.local_complete().await
    }

    pub async fn accept_answer(&self, answer: RTCSessionDescription) -> Result<()> {
        Ok(self.pc.set_remote_description(answer).await?)
    }

    async fn local_complete(&self) -> Result<RTCSessionDescription> {
        tokio::time::timeout(Duration::from_secs(10), self.gathered.notified()).await.ok();
        self.pc.local_description().await.ok_or_else(|| anyhow!("sem local description"))
    }

    /// Espera conectar, deixa o teste rodar `secs` segundos e imprime o resultado.
    pub async fn run_for(&mut self, secs: u64) -> Result<()> {
        let t0 = Instant::now();
        let connected = tokio::time::timeout(Duration::from_secs(30), async {
            while let Some(s) = self.states.recv().await {
                println!("estado da conexão: {s}");
                match s {
                    RTCPeerConnectionState::Connected => return true,
                    RTCPeerConnectionState::Failed => return false,
                    _ => {}
                }
            }
            false
        })
        .await
        .unwrap_or(false);
        if !connected {
            return Err(anyhow!("não conectou (timeout/falha)"));
        }
        println!("CONECTADO em {:.2}s", t0.elapsed().as_secs_f64());
        if let Some((track, sender)) = self.video_tx.take() {
            // O answerer pode negociar vários codecs (VP8 etc.): escolhe explicitamente o H.264.
            let params = sender.get_parameters().await?;
            let is_h264 = |c: &&rtc::rtp_transceiver::rtp_sender::RTCRtpCodecParameters| {
                c.rtp_codec.mime_type.eq_ignore_ascii_case(MIME_TYPE_H264)
            };
            let pt = params.rtp_parameters.codecs.iter().filter(is_h264)
                .find(|c| c.rtp_codec.sdp_fmtp_line.contains("packetization-mode=1"))
                .or_else(|| params.rtp_parameters.codecs.iter().find(is_h264))
                .map(|c| c.payload_type).ok_or_else(|| anyhow!("H.264 não negociado"))?;
            let ssrc = *track.ssrcs().await.first().ok_or_else(|| anyhow!("sem ssrc"))?;
            println!("enviando vídeo H.264 {}x{} (pt {pt})", video::W, video::H);
            video::send_loop(track, ssrc, pt, 30, 3000, secs).await?;
        } else {
            tokio::time::sleep(Duration::from_secs(secs)).await;
        }
        println!("{}", self.stats.report());
        if *self.rx.frames.lock().unwrap() > 0 || self.rx.first.lock().unwrap().is_some() {
            println!("{}", self.rx.report());
        }
        self.pc.close().await?;
        Ok(())
    }
}

pub fn sdp_to_json(d: &RTCSessionDescription) -> Result<String> {
    Ok(serde_json::to_string(d)?)
}
pub fn sdp_from_json(s: &str) -> Result<RTCSessionDescription> {
    Ok(serde_json::from_str(s)?)
}

fn rand_ssrc() -> u32 {
    (SystemTimeNanos::now() as u32) | 1
}
struct SystemTimeNanos;
impl SystemTimeNanos {
    fn now() -> u128 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    }
}
