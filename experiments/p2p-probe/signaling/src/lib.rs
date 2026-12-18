//! Sinalizador mínimo: uma sala = um Durable Object, clientes ligados por WebSocket.
//! O servidor NÃO entende SDP: só repassa `data` de um peer para outro.
//!
//! Cliente -> servidor: {"t":"relay","to":"<id>"|null,"data":<qualquer json>}
//! Servidor -> cliente: {"t":"welcome","id","peers":[..]} | {"t":"joined","id"}
//!                      {"t":"left","id"} | {"t":"msg","from","data"}
use serde::{Deserialize, Serialize};
use serde_json::Value;
use worker::*;

/// Página de visualização para navegador (celular), servida pelo próprio Worker.
const VIEWER_HTML: &str = include_str!("../viewer.html");

const MAX_PEERS: usize = 6;

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    // GET /room/<código>  (Upgrade: websocket)
    let url = req.url()?;
    let Some(code) = url.path().strip_prefix("/room/").filter(|c| !c.is_empty()) else {
        // GET / -> página do receptor (para abrir no celular): /?room=<código>
        return Response::from_html(VIEWER_HTML);
    };
    let stub = env.durable_object("ROOM")?.id_from_name(code)?.get_stub()?;
    stub.fetch_with_request(req).await
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum In {
    Relay { to: Option<String>, data: Value },
}

#[derive(Serialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum Out<'a> {
    Welcome { id: &'a str, peers: Vec<String> },
    Joined { id: &'a str },
    Left { id: &'a str },
    Msg { from: &'a str, data: &'a Value },
}

#[durable_object]
pub struct Room {
    state: State,
}

impl Room {
    /// id do peer fica no "attachment" do socket (sobrevive à hibernação do DO)
    fn id_of(ws: &WebSocket) -> Option<String> {
        ws.deserialize_attachment::<String>().ok().flatten()
    }
    fn notify_left(&self, ws: &WebSocket) {
        if let Some(me) = Self::id_of(ws) {
            for (id, w) in self.peers() {
                if id != me {
                    let _ = w.send(&Out::Left { id: &me });
                }
            }
        }
    }
    fn peers(&self) -> Vec<(String, WebSocket)> {
        self.state
            .get_websockets()
            .into_iter()
            .filter_map(|w| Self::id_of(&w).map(|id| (id, w)))
            .collect()
    }
}

impl DurableObject for Room {
    fn new(state: State, _env: Env) -> Self {
        Self { state }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        if req.headers().get("Upgrade")?.as_deref() != Some("websocket") {
            return Response::error("esperava WebSocket", 426);
        }
        let others = self.peers();
        let pair = WebSocketPair::new()?;
        if others.len() >= MAX_PEERS {
            pair.server.accept()?;
            pair.server.close(Some(1008), Some("sala cheia"))?;
            return Response::from_websocket(pair.client);
        }
        let mut b = [0u8; 4];
        getrandom::getrandom(&mut b).map_err(|e| Error::RustError(e.to_string()))?;
        let id: String = b.iter().map(|x| format!("{x:02x}")).collect();
        self.state.accept_web_socket(&pair.server);
        pair.server.serialize_attachment(&id)?;
        pair.server.send(&Out::Welcome { id: &id, peers: others.iter().map(|(i, _)| i.clone()).collect() })?;
        for (_, w) in &others {
            let _ = w.send(&Out::Joined { id: &id });
        }
        Response::from_websocket(pair.client)
    }

    async fn websocket_message(&self, ws: WebSocket, msg: WebSocketIncomingMessage) -> Result<()> {
        let (Some(me), WebSocketIncomingMessage::String(s)) = (Self::id_of(&ws), msg) else { return Ok(()) };
        let Ok(In::Relay { to, data }) = serde_json::from_str(&s) else { return Ok(()) };
        for (id, w) in self.peers() {
            if id != me && to.as_deref().map_or(true, |t| t == id) {
                let _ = w.send(&Out::Msg { from: &me, data: &data });
            }
        }
        Ok(())
    }

    async fn websocket_close(&self, ws: WebSocket, _c: usize, _r: String, _w: bool) -> Result<()> {
        self.notify_left(&ws);
        Ok(())
    }

    async fn websocket_error(&self, ws: WebSocket, _e: Error) -> Result<()> {
        self.notify_left(&ws);
        Ok(())
    }
}
