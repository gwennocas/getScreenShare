//! Teste manual: grava 10 s do som do computador (sem o Discord), passa pelo Opus,
//! grava dois .wav, mostra os níveis e, com `--tocar`, toca o resultado pelo mixer.
//!
//!     cargo run --release --bin gss-audio-test -- [--tocar] [pasta]

#[cfg(not(windows))]
fn main() {
    eprintln!("A captura sem o Discord só existe no Windows.");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    if let Err(error) = run() {
        eprintln!("Erro: {error}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn run() -> Result<(), String> {
    use gss_audio::{
        capture::LoopbackCapture, codec, dbfs, levels, mixer, CHANNELS, FRAME_SAMPLES,
    };
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::{Duration, Instant};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let play = args.iter().any(|a| a == "--tocar");
    let dir = std::path::PathBuf::from(
        args.iter()
            .find(|a| !a.starts_with("--"))
            .map_or(".", |s| s),
    );

    let pid = match gss_audio::discord::discord_pid() {
        Ok(pid) => {
            println!("Discord encontrado (PID {pid}); o som dele fica de fora.");
            pid
        }
        Err(why) => {
            // Sem Discord, exclui este próprio programa: o resto do som do computador entra igual.
            println!("{why} Gravando sem excluir o Discord.");
            std::process::id()
        }
    };

    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let capture = LoopbackCapture::start(
        pid,
        Box::new(move |chunk| {
            let _ = tx.send(chunk.to_vec());
        }),
    )?;
    println!("Gravando 10 s... toque algum som no computador.");
    let mut raw = Vec::new();
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(chunk) => raw.extend(chunk),
            Err(_) if !capture.is_running() => {
                return Err("A captura parou (o Discord fechou?).".into())
            }
            Err(_) => {}
        }
    }
    drop(capture);

    let mut encoder = codec::Encoder::new(96_000)?;
    let mut decoder = codec::Decoder::new()?;
    let mut packets = Vec::new();
    for chunk in raw.chunks(480 * CHANNELS) {
        packets.extend(encoder.push(chunk)?);
    }
    let mut decoded = Vec::with_capacity(raw.len());
    for packet in &packets {
        decoded.extend(decoder.decode(packet)?);
    }

    let seconds = raw.len() as f32 / (gss_audio::SAMPLE_RATE as f32 * CHANNELS as f32);
    let bytes: usize = packets.iter().map(Vec::len).sum();
    for (name, pcm) in [("original", &raw), ("opus", &decoded)] {
        let (peak, rms) = levels(pcm);
        println!(
            "{name:>8}: pico {:6.1} dBFS, RMS {:6.1} dBFS",
            dbfs(peak),
            dbfs(rms)
        );
    }
    println!(
        "{seconds:.1} s capturados, {} pacotes Opus, {:.0} kbit/s",
        packets.len(),
        bytes as f32 * 8.0 / seconds.max(0.001) / 1000.0
    );
    if levels(&raw).0 == 0.0 {
        println!("Aviso: só silêncio. Havia algum som tocando (fora do Discord)?");
    }

    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for (file, pcm) in [
        ("gss-audio-original.wav", &raw),
        ("gss-audio-opus.wav", &decoded),
    ] {
        let path = dir.join(file);
        write_wav(&path, pcm).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("Gravado {}", path.display());
    }

    if play {
        let mixer = Arc::new(Mutex::new(mixer::Mixer::default()));
        let _output = mixer::Output::start(mixer.clone())?;
        println!("Tocando a versão Opus...");
        // Entrega em tempo real, um pacote a cada 20 ms, como chegaria da rede.
        let start = Instant::now();
        for (i, frame) in decoded.chunks(FRAME_SAMPLES * CHANNELS).enumerate() {
            mixer.lock().unwrap().push("teste", frame);
            let due = start + Duration::from_millis(20 * (i as u64 + 1));
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    Ok(())
}

/// WAV PCM float 32 bits, estéreo, 48 kHz.
#[cfg(windows)]
fn write_wav(path: &std::path::Path, pcm: &[f32]) -> std::io::Result<()> {
    let data_len = (pcm.len() * 4) as u32;
    let rate = gss_audio::SAMPLE_RATE;
    let channels = gss_audio::CHANNELS as u16;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend(b"RIFF");
    out.extend((36 + data_len).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(3u16.to_le_bytes()); // IEEE float
    out.extend(channels.to_le_bytes());
    out.extend(rate.to_le_bytes());
    out.extend((rate * channels as u32 * 4).to_le_bytes());
    out.extend((channels * 4).to_le_bytes());
    out.extend(32u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data_len.to_le_bytes());
    for s in pcm {
        out.extend(s.to_le_bytes());
    }
    std::fs::write(path, out)
}
