//! Cliente do sinalizador (WebSocket). Protocolo descrito em signaling/src/lib.rs.
use anyhow::Result;
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Event {
    Welcome { id: String, peers: Vec<String> },
    Joined { id: String },
    Left { id: String },
    Msg { from: String, data: Value },
}

pub struct Signal {
    pub rx: mpsc::UnboundedReceiver<Event>,
    tx: mpsc::UnboundedSender<String>,
}

impl Signal {
    pub async fn connect(base: &str, room: &str) -> Result<Self> {
        let url = format!("{}/room/{}", base.trim_end_matches('/'), room);
        let (ws, _) = connect_async(url).await?;
        let (mut w, mut r) = ws.split();
        let (etx, rx) = mpsc::unbounded_channel();
        let (tx, mut orx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(s) = orx.recv().await {
                if w.send(Message::text(s)).await.is_err() {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            while let Some(Ok(m)) = r.next().await {
                if let Message::Text(t) = m {
                    if let Ok(ev) = serde_json::from_str(t.as_str()) {
                        let _ = etx.send(ev);
                    }
                }
            }
        });
        Ok(Self { rx, tx })
    }

    pub fn send(&self, to: &str, data: Value) {
        let _ = self.tx.send(json!({"t":"relay","to":to,"data":data}).to_string());
    }
}
