//! Vídeo de teste: gera quadros 1280x720 (padrão animado + relógio em "bits" na faixa de cima),
//! codifica em H.264 (openh264), envia por uma trilha RTP e, do outro lado, decodifica e lê o relógio
//! de volta. Isso dá o atraso "vidro a vidro" REAL, mas só vale quando os dois processos estão na
//! mesma máquina (mesmo relógio). Entre máquinas diferentes, só fps/bitrate são confiáveis.
use bytes::Bytes;
use openh264::decoder::Decoder;
use openh264::encoder::{Profile, BitRate, Encoder, EncoderConfig, FrameRate, UsageType};
use openh264::formats::{YUVBuffer, YUVSource};
use rtc::media::Sample;
use rtc::peer_connection::configuration::media_engine::MIME_TYPE_H264;
use rtc::rtp::codec::h264::H264Packet;
use rtc::rtp::packetizer::Depacketizer;
use rtc::rtp_transceiver::rtp_sender::{RTCRtpCodec, RTCRtpCodecParameters};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;
use webrtc::media_stream::track_remote::{TrackRemote, TrackRemoteEvent};

pub const W: usize = 1280;
pub const H: usize = 720;
const BLOCK: usize = 40; // 24 blocos * 40px = 960px de largura útil
const BITS: usize = 24;
const MASK: u128 = (1 << BITS) - 1;

pub fn h264_codec() -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        rtp_codec: RTCRtpCodec {
            mime_type: MIME_TYPE_H264.to_owned(),
            clock_rate: 90000,
            channels: 0,
            sdp_fmtp_line: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f".to_owned(),
            rtcp_feedback: vec![],
        },
        payload_type: 102,
        ..Default::default()
    }
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()
}

fn make_frame(buf: &mut [u8], n: u32) {
    let (y, uv) = buf.split_at_mut(W * H);
    let (u, v) = uv.split_at_mut(W * H / 4);
    for row in 0..H {
        for col in 0..W {
            y[row * W + col] = (((col + n as usize * 4) / 8 + row / 4) % 200 + 30) as u8;
        }
    }
    u.fill(128);
    v.fill(128);
    let t = now_ms() & MASK;
    for b in 0..BITS {
        let val = if (t >> b) & 1 == 1 { 235 } else { 16 };
        for row in 0..BLOCK {
            y[row * W + b * BLOCK..row * W + (b + 1) * BLOCK].fill(val);
        }
    }
}

fn read_clock(y: &[u8], stride: usize) -> u128 {
    let mut t = 0u128;
    for b in 0..BITS {
        if y[(BLOCK / 2) * stride + b * BLOCK + BLOCK / 2] > 128 {
            t |= 1 << b;
        }
    }
    t
}

pub async fn send_loop(track: Arc<TrackLocalStaticSample>, ssrc: u32, pt: u8, fps: u32, kbps: u32, secs: u64) -> anyhow::Result<()> {
    let cfg = EncoderConfig::new()
        .bitrate(BitRate::from_bps(kbps * 1000))
        .max_frame_rate(FrameRate::from_hz(fps as f32))
        .usage_type(UsageType::ScreenContentRealTime)
        .profile(Profile::Baseline);
    let mut enc = Encoder::with_api_config(openh264::OpenH264API::from_source(), cfg)?;
    let mut raw = vec![0u8; W * H * 3 / 2];
    let mut tick = tokio::time::interval(Duration::from_millis(1000 / fps as u64));
    let end = Instant::now() + Duration::from_secs(secs);
    let (mut n, mut bytes, mut enc_ms) = (0u32, 0usize, 0f64);
    while Instant::now() < end {
        tick.tick().await;
        let data = tokio::task::block_in_place(|| {
            let t0 = Instant::now();
            make_frame(&mut raw, n);
            if n % (fps * 2) == 0 {
                enc.force_intra_frame();
            }
            let out = enc.encode(&YUVBuffer::from_vec(raw.clone(), W, H)).map(|b| b.to_vec());
            enc_ms += t0.elapsed().as_secs_f64() * 1000.0;
            out
        })?;
        bytes += data.len();
        track
            .sample_writer(ssrc, pt)
            .write_sample(&Sample {
                data: Bytes::from(data),
                duration: Duration::from_millis(1000 / fps as u64),
                ..Sample::new(Instant::now())
            })
            .await?;
        n += 1;
    }
    println!(
        "[envio] {n} quadros, {:.0} kbps médios, codificação {:.1} ms/quadro",
        bytes as f64 * 8.0 / secs as f64 / 1000.0,
        enc_ms / n.max(1) as f64
    );
    Ok(())
}

#[derive(Default)]
pub struct RxStats {
    pub frames: Mutex<u32>,
    pub bytes: Mutex<usize>,
    pub latency_ms: Mutex<Vec<f64>>,
    pub first: Mutex<Option<Instant>>,
}

impl RxStats {
    pub fn report(&self) -> String {
        let frames = *self.frames.lock().unwrap();
        if frames == 0 {
            return "[recepção] nenhum quadro decodificado".into();
        }
        let secs = self.first.lock().unwrap().map(|t| t.elapsed().as_secs_f64()).unwrap_or(1.0);
        let mut v = self.latency_ms.lock().unwrap().clone();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p = |q: f64| v[((v.len() - 1) as f64 * q) as usize];
        format!(
            "[recepção] {frames} quadros em {secs:.1}s = {:.1} fps, {:.0} kbps | atraso vidro-a-vidro (mesma máquina): p50 {:.0} ms, p95 {:.0} ms, máx {:.0} ms",
            frames as f64 / secs,
            *self.bytes.lock().unwrap() as f64 * 8.0 / secs / 1000.0,
            p(0.5), p(0.95), v[v.len() - 1]
        )
    }
}

pub async fn recv_loop(track: Arc<dyn TrackRemote>, stats: Arc<RxStats>) {
    let mut dep = H264Packet::default();
    let mut dec = match Decoder::new() {
        Ok(d) => d,
        Err(e) => return eprintln!("decoder: {e}"),
    };
    let mut au: Vec<u8> = Vec::new();
    while let Some(ev) = track.poll().await {
        let TrackRemoteEvent::OnRtpPacket(pkt) = ev else { continue };
        if let Ok(b) = dep.depacketize(&pkt.payload) {
            au.extend_from_slice(&b);
        }
        if !pkt.header.marker {
            continue;
        }
        let data = std::mem::take(&mut au);
        *stats.bytes.lock().unwrap() += data.len();
        if let Ok(Some(img)) = dec.decode(&data) {
            let (_, ys, _) = img.strides();
            let sent = read_clock(img.y(), ys);
            let lat = (now_ms() & MASK).wrapping_sub(sent) & MASK;
            stats.first.lock().unwrap().get_or_insert_with(Instant::now);
            *stats.frames.lock().unwrap() += 1;
            stats.latency_ms.lock().unwrap().push(lat as f64);
        }
    }
}
