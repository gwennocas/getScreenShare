//! p2p-probe: protótipo de conexão P2P (webrtc-rs) com duas formas de sinalização.
//!   room <código>        usa o sinalizador (Cloudflare Worker) — modo normal
//!   manual-offer         gera um código; você cola o código de resposta
//!   manual-answer        cola o código do outro lado e devolve a resposta
mod code;
mod net;
mod signal;
mod video;

use anyhow::Result;
use clap::{Parser, Subcommand};
use net::{Peer, VideoMode, sdp_from_json, sdp_to_json};
use serde_json::json;
use signal::{Event, Signal};

#[derive(Parser)]
struct Cli {
    /// STUN público (único servidor de terceiros usado)
    #[arg(long, global = true, default_value = "stun:stun.l.google.com:19302")]
    stun: String,
    /// IP local para escutar UDP (padrão: detecta)
    #[arg(long, global = true)]
    bind_ip: Option<String>,
    /// segundos medindo depois de conectar
    #[arg(long, global = true, default_value_t = 10)]
    secs: u64,
    /// vídeo de teste: send (envia), recv (recebe) ou none
    #[arg(long, global = true, value_enum, default_value = "none")]
    video: VideoMode,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    Room {
        code: String,
        #[arg(long, default_value = "ws://127.0.0.1:8787")]
        signal: String,
    },
    ManualOffer,
    ManualAnswer,
}

fn read_line(prompt: &str) -> Result<String> {
    eprint!("{prompt}");
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    Ok(s.trim().to_owned())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut peer = Peer::new(cli.bind_ip.clone(), &cli.stun, cli.video).await?;
    match cli.cmd {
        Cmd::ManualOffer => {
            let offer = peer.make_offer().await?;
            println!("\n=== CÓDIGO DA OFERTA (mande para o outro lado) ===\n{}\n", code::encode(&sdp_to_json(&offer)?));
            let ans = read_line("Cole o código de resposta e dê Enter: ")?;
            peer.accept_answer(sdp_from_json(&code::decode(&ans)?)?).await?;
        }
        Cmd::ManualAnswer => {
            let off = read_line("Cole o código da oferta e dê Enter: ")?;
            let answer = peer.make_answer(sdp_from_json(&code::decode(&off)?)?).await?;
            println!("\n=== CÓDIGO DE RESPOSTA (devolva para quem ofereceu) ===\n{}\n", code::encode(&sdp_to_json(&answer)?));
        }
        Cmd::Room { code, signal } => {
            let mut sig = Signal::connect(&signal, &code).await?;
            // Regra simples para 2 pessoas: quem chega depois liga para quem já estava.
            loop {
                match sig.rx.recv().await {
                    Some(Event::Welcome { id, peers }) => {
                        println!("entrei na sala {code} como {id}; já na sala: {peers:?}");
                        if let Some(other) = peers.first() {
                            let offer = peer.make_offer().await?;
                            sig.send(other, json!({"offer": sdp_to_json(&offer)?}));
                        }
                    }
                    Some(Event::Msg { from, data }) => {
                        if let Some(o) = data["offer"].as_str() {
                            let answer = peer.make_answer(sdp_from_json(o)?).await?;
                            sig.send(&from, json!({"answer": sdp_to_json(&answer)?}));
                            break;
                        } else if let Some(a) = data["answer"].as_str() {
                            peer.accept_answer(sdp_from_json(a)?).await?;
                            break;
                        }
                    }
                    Some(_) => {}
                    None => anyhow::bail!("sinalizador caiu"),
                }
            }
        }
    }
    peer.run_for(cli.secs).await
}
