//! Protocolo de mensagens da sala do getScreenShare.
//!
//! Três canais, todos JSON de texto:
//!
//! - [`ClientMsg`]: app/celular → servidor de sinalização (WebSocket).
//! - [`ServerMsg`]: servidor → app/celular (WebSocket).
//! - [`PeerMsg`]: par ↔ par no data channel [`DATA_CHANNEL_LABEL`] (chat).
//!
//! Toda mensagem tem a etiqueta `"t"`. Exemplo de entrada:
//!
//! ```
//! use gss_protocol::*;
//! let join = ClientMsg::join("  Gwen ", "minha sala", "segredo", Role::Participant).unwrap();
//! assert_eq!(
//!     join.to_json(),
//!     r#"{"t":"join","v":1,"name":"Gwen","room":"minha sala","access_code":"segredo","role":"participant"}"#
//! );
//! let back = ClientMsg::from_json(&join.to_json()).unwrap();
//! assert_eq!(back, join);
//! ```
//!
//! Fluxo: o cliente abre o WebSocket e manda `join`. O servidor confere
//! ([`Join::check`]) e responde `welcome` com o próprio id e quem já está na sala, ou
//! `error` e fecha. Depois o servidor avisa `peer_joined`, `peer_updated`, `peer_left`
//! e repassa `signal` entre pares sem ler o conteúdo. Quem entra numa sala com gente
//! cria a oferta para cada par que já estava (e a perfect negotiation resolve colisões).
//!
//! Só depende de `serde` e `serde_json`: compila para nativo e `wasm32-unknown-unknown`.

use serde::{Deserialize, Serialize};

pub mod error;
pub mod media;
pub mod signal;
pub mod validate;

pub use error::ErrorCode;
pub use media::{ConnectionQuality, ContentHint, MediaState, ScreenShare, VideoQuality};
pub use signal::{
    is_polite, IceCandidate, Negotiation, OnDescription, SdpType, SessionDescription, SignalPayload,
};
pub use validate::{
    clean_chat, normalize_name, normalize_room, validate_chat, DEFAULT_NAME, MAX_CHAT_CHARS,
    MAX_NAME_CHARS, MAX_ROOM_CHARS,
};

/// Versão do protocolo. Suba quando uma mudança quebrar clientes antigos.
/// Campos novos opcionais (com `#[serde(default)]`) não precisam de versão nova.
pub const PROTOCOL_VERSION: u16 = 1;
/// Menor versão de cliente que este código ainda aceita.
pub const MIN_COMPATIBLE_VERSION: u16 = 1;
/// Máximo de pessoas por sala (contando quem só assiste pelo celular).
pub const MAX_PEERS: usize = 6;
/// Tamanho máximo de uma mensagem no fio (uma oferta SDP com vídeo+áudio fica bem abaixo).
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// Rótulo do data channel de chat entre pares.
pub const DATA_CHANNEL_LABEL: &str = "gss";
/// Texto exato do ping, para o auto-resposta de WebSocket do Durable Object
/// (`setWebSocketAutoResponse`) responder sem acordar a sala.
pub const PING_JSON: &str = r#"{"t":"ping"}"#;
/// Resposta exata ao [`PING_JSON`].
pub const PONG_JSON: &str = r#"{"t":"pong"}"#;

/// Confere se a versão do outro lado é aceita.
pub fn check_version(v: u16) -> Result<(), ErrorCode> {
    if (MIN_COMPATIBLE_VERSION..=PROTOCOL_VERSION).contains(&v) {
        Ok(())
    } else {
        Err(ErrorCode::VersionMismatch)
    }
}

/// Id de uma pessoa na sala, dado pelo servidor: 1 a 32 caracteres `[0-9A-Za-z_-]`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PeerId(String);

impl PeerId {
    pub const MAX_LEN: usize = 32;

    pub fn new(id: impl Into<String>) -> Result<Self, ErrorCode> {
        let id = id.into();
        let ok = !id.is_empty()
            && id.len() <= Self::MAX_LEN
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if ok {
            Ok(Self(id))
        } else {
            Err(ErrorCode::BadMessage)
        }
    }

    /// Id aleatório a partir de bytes (o servidor passa `getrandom`): hex minúsculo.
    pub fn from_random(bytes: &[u8]) -> Self {
        let mut s = String::with_capacity(bytes.len() * 2);
        for b in bytes.iter().take(Self::MAX_LEN / 2) {
            s.push(char::from_digit(u32::from(b >> 4), 16).unwrap_or('0'));
            s.push(char::from_digit(u32::from(b & 0xf), 16).unwrap_or('0'));
        }
        if s.is_empty() {
            s.push('0');
        }
        Self(s)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for PeerId {
    type Error = ErrorCode;
    fn try_from(s: String) -> Result<Self, ErrorCode> {
        Self::new(s)
    }
}

impl From<PeerId> for String {
    fn from(p: PeerId) -> String {
        p.0
    }
}

impl core::fmt::Display for PeerId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Papel na sala.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// App de desktop: pode enviar tela, câmera e áudio.
    #[default]
    Participant,
    /// Celular: só recebe (não publica nada), mas conta no limite da sala e usa o chat.
    Viewer,
}

/// Pedido de entrada na sala.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Join {
    /// Versão do protocolo do cliente. Ausente = 0 = cliente antigo demais.
    #[serde(default)]
    pub v: u16,
    pub name: String,
    pub room: String,
    pub access_code: String,
    #[serde(default)]
    pub role: Role,
}

impl Join {
    /// Monta um `join` já normalizado (o que o cliente deve usar).
    pub fn new(name: &str, room: &str, access_code: &str, role: Role) -> Result<Self, ErrorCode> {
        validate::validate_access_code(access_code)?;
        Ok(Self {
            v: PROTOCOL_VERSION,
            name: normalize_name(name),
            room: normalize_room(room)?,
            access_code: access_code.to_owned(),
            role,
        })
    }

    /// O que o servidor deve conferir, na ordem: versão, código, sala, nome.
    /// A comparação do código com o segredo fica com o servidor (tempo constante).
    pub fn check(&self) -> Result<(), ErrorCode> {
        check_version(self.v)?;
        validate::validate_access_code(&self.access_code)?;
        if !validate::is_valid_room(&self.room) {
            return Err(ErrorCode::InvalidRoom);
        }
        if !validate::is_valid_name(&self.name) {
            return Err(ErrorCode::InvalidName);
        }
        Ok(())
    }
}

/// Uma pessoa na sala, como os outros a veem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub id: PeerId,
    pub name: String,
    #[serde(default)]
    pub role: Role,
    #[serde(default)]
    pub media: MediaState,
    #[serde(default)]
    pub connection: ConnectionQuality,
}

/// Servidor ICE no formato do navegador (`RTCIceServer`). TURN vem com credencial efêmera.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IceServer {
    pub urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

/// Cliente → servidor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ClientMsg {
    /// Primeira mensagem obrigatória.
    Join(Join),
    /// Repassar sinalização para um par.
    Signal { to: PeerId, payload: SignalPayload },
    /// Mudou o que estou enviando (tela, câmera, qualidade).
    Media { media: MediaState },
    /// Mudou a qualidade da minha conexão.
    Connection { quality: ConnectionQuality },
    /// Saída voluntária (fechar o socket também vale).
    Leave,
    /// Mantém o socket vivo. Mande exatamente [`PING_JSON`].
    Ping,
}

/// Servidor → cliente.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ServerMsg {
    /// Entrada aceita.
    Welcome {
        v: u16,
        /// Meu id nesta sala.
        id: PeerId,
        /// Nome normalizado da sala.
        room: String,
        /// Quem já estava (sem mim).
        peers: Vec<PeerInfo>,
        #[serde(default = "default_max_peers")]
        max_peers: usize,
        /// STUN/TURN para a PeerConnection. Vazio = usar o padrão do cliente.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ice_servers: Vec<IceServer>,
    },
    PeerJoined {
        peer: PeerInfo,
    },
    /// Mídia ou conexão de alguém mudou (vem a ficha inteira).
    PeerUpdated {
        peer: PeerInfo,
    },
    PeerLeft {
        id: PeerId,
    },
    /// Sinalização vinda de um par.
    Signal {
        from: PeerId,
        payload: SignalPayload,
    },
    /// Recusa. Se [`ErrorCode::is_fatal`], o servidor fecha o socket em seguida.
    Error {
        code: ErrorCode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Pong,
    /// Tipo que esta versão não conhece (servidor mais novo): ignorar.
    #[serde(other)]
    Unknown,
}

fn default_max_peers() -> usize {
    MAX_PEERS
}

/// Mensagem de chat (data channel, sem histórico: só quem está conectado recebe).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chat {
    pub text: String,
    /// Hora de envio em ms desde 1970 (relógio de quem mandou; só para exibir).
    #[serde(default)]
    pub sent_at_ms: u64,
}

/// Par ↔ par, no data channel [`DATA_CHANNEL_LABEL`] (confiável e ordenado).
/// O remetente é o par do outro lado do canal, por isso não vai no JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum PeerMsg {
    Chat(Chat),
    /// Tipo que esta versão não conhece: ignorar.
    #[serde(other)]
    Unknown,
}

impl PeerMsg {
    /// Monta um chat a partir do que a pessoa digitou. `None` se ficar vazio.
    pub fn chat(input: &str, sent_at_ms: u64) -> Option<Self> {
        clean_chat(input).map(|text| Self::Chat(Chat { text, sent_at_ms }))
    }
}

/// Lê uma mensagem do fio: recusa as grandes demais e o JSON inválido com
/// [`ErrorCode::BadMessage`].
pub fn decode<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, ErrorCode> {
    if s.len() > MAX_MESSAGE_BYTES {
        return Err(ErrorCode::BadMessage);
    }
    serde_json::from_str(s).map_err(|_| ErrorCode::BadMessage)
}

fn encode<T: Serialize>(m: &T) -> String {
    // Nossos tipos só têm strings, números, bools e mapas com chave string: não falha.
    serde_json::to_string(m).unwrap_or_default()
}

macro_rules! json_methods {
    ($($t:ty),*) => {$(
        impl $t {
            pub fn to_json(&self) -> String { encode(self) }
            pub fn from_json(s: &str) -> Result<Self, ErrorCode> { decode(s) }
        }
    )*};
}
json_methods!(ClientMsg, ServerMsg, PeerMsg);

impl ClientMsg {
    /// Atalho para [`Join::new`].
    pub fn join(name: &str, room: &str, access_code: &str, role: Role) -> Result<Self, ErrorCode> {
        Join::new(name, room, access_code, role).map(Self::Join)
    }
}

impl PeerMsg {
    /// Lê e valida (chat vazio ou com mais de 400 caracteres vira [`ErrorCode::InvalidChat`]).
    pub fn from_json_checked(s: &str) -> Result<Self, ErrorCode> {
        let m = Self::from_json(s)?;
        if let Self::Chat(c) = &m {
            validate_chat(&c.text)?;
        }
        Ok(m)
    }
}

impl ServerMsg {
    pub fn error(code: ErrorCode) -> Self {
        Self::Error { code, detail: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pid(s: &str) -> PeerId {
        PeerId::new(s).unwrap()
    }

    #[test]
    fn join_is_normalized_and_checked() {
        let ClientMsg::Join(j) = ClientMsg::join("", "  sala   1 ", "x", Role::Viewer).unwrap()
        else {
            panic!()
        };
        assert_eq!(j.name, "Convidado");
        assert_eq!(j.room, "sala 1");
        assert_eq!(j.v, PROTOCOL_VERSION);
        assert!(j.check().is_ok());
        assert_eq!(
            ClientMsg::join("a", "sala/1", "x", Role::Viewer),
            Err(ErrorCode::InvalidRoom)
        );
        assert_eq!(
            ClientMsg::join("a", "sala", "", Role::Viewer),
            Err(ErrorCode::BadAccessCode)
        );
    }

    #[test]
    fn server_rejects_raw_join() {
        let raw = |v: serde_json::Value| match ClientMsg::from_json(&v.to_string()).unwrap() {
            ClientMsg::Join(j) => j.check(),
            _ => panic!(),
        };
        let ok = json!({"t":"join","v":1,"name":"Gwen","room":"sala","access_code":"x"});
        assert_eq!(raw(ok), Ok(()));
        assert_eq!(
            raw(json!({"t":"join","name":"Gwen","room":"sala","access_code":"x"})),
            Err(ErrorCode::VersionMismatch)
        );
        assert_eq!(
            raw(json!({"t":"join","v":99,"name":"Gwen","room":"sala","access_code":"x"})),
            Err(ErrorCode::VersionMismatch)
        );
        assert_eq!(
            raw(json!({"t":"join","v":1,"name":"Gwen","room":" sala","access_code":"x"})),
            Err(ErrorCode::InvalidRoom)
        );
        assert_eq!(
            raw(json!({"t":"join","v":1,"name":"","room":"sala","access_code":"x"})),
            Err(ErrorCode::InvalidName)
        );
        assert_eq!(
            raw(json!({"t":"join","v":1,"name":"a\u{7}b","room":"sala","access_code":"x"})),
            Err(ErrorCode::InvalidName)
        );
        assert_eq!(
            raw(json!({"t":"join","v":1,"name":"Gwen","room":"sala","access_code":""})),
            Err(ErrorCode::BadAccessCode)
        );
    }

    #[test]
    fn client_messages_roundtrip() {
        let msgs = [
            ClientMsg::join("Gwen", "sala", "x", Role::Participant).unwrap(),
            ClientMsg::Signal {
                to: pid("ab12"),
                payload: SignalPayload::RestartIce { session: 3 },
            },
            ClientMsg::Media {
                media: MediaState {
                    screen: Some(ScreenShare {
                        quality: VideoQuality::Source60,
                        content: ContentHint::Detail,
                        audio: true,
                    }),
                    camera: false,
                },
            },
            ClientMsg::Connection {
                quality: ConnectionQuality::Poor,
            },
            ClientMsg::Leave,
            ClientMsg::Ping,
        ];
        for m in msgs {
            assert_eq!(ClientMsg::from_json(&m.to_json()).unwrap(), m);
        }
        assert_eq!(ClientMsg::Ping.to_json(), PING_JSON);
        assert_eq!(ServerMsg::Pong.to_json(), PONG_JSON);
    }

    #[test]
    fn server_messages_roundtrip() {
        let peer = PeerInfo {
            id: pid("0a0b"),
            name: "Gwen".into(),
            role: Role::Participant,
            media: MediaState {
                screen: Some(ScreenShare::default()),
                camera: true,
            },
            connection: ConnectionQuality::Good,
        };
        let msgs = [
            ServerMsg::Welcome {
                v: PROTOCOL_VERSION,
                id: pid("ffee"),
                room: "sala".into(),
                peers: vec![peer.clone()],
                max_peers: MAX_PEERS,
                ice_servers: vec![IceServer {
                    urls: vec!["turn:turn.example:3478".into()],
                    username: Some("u".into()),
                    credential: Some("p".into()),
                }],
            },
            ServerMsg::PeerJoined { peer: peer.clone() },
            ServerMsg::PeerUpdated { peer },
            ServerMsg::PeerLeft { id: pid("0a0b") },
            ServerMsg::Signal {
                from: pid("0a0b"),
                payload: SignalPayload::Bye { session: 1 },
            },
            ServerMsg::error(ErrorCode::RoomFull),
            ServerMsg::Pong,
        ];
        for m in msgs {
            assert_eq!(ServerMsg::from_json(&m.to_json()).unwrap(), m);
        }
    }

    #[test]
    fn wire_format_is_stable() {
        assert_eq!(
            ServerMsg::PeerLeft { id: pid("ab") }.to_json(),
            r#"{"t":"peer_left","id":"ab"}"#
        );
        assert_eq!(
            ServerMsg::error(ErrorCode::RateLimited).to_json(),
            r#"{"t":"error","code":"rate_limited"}"#
        );
        let w: ServerMsg =
            ServerMsg::from_json(r#"{"t":"welcome","v":1,"id":"ab","room":"s","peers":[]}"#)
                .unwrap();
        let ServerMsg::Welcome {
            max_peers,
            ice_servers,
            ..
        } = w
        else {
            panic!()
        };
        assert_eq!(max_peers, 6);
        assert!(ice_servers.is_empty());
    }

    #[test]
    fn forward_compatible() {
        assert_eq!(
            ServerMsg::from_json(r#"{"t":"novidade","x":1}"#).unwrap(),
            ServerMsg::Unknown
        );
        assert_eq!(
            PeerMsg::from_json(r#"{"t":"reacao","emoji":"👍"}"#).unwrap(),
            PeerMsg::Unknown
        );
        let e = ServerMsg::from_json(r#"{"t":"error","code":"codigo_futuro"}"#).unwrap();
        assert_eq!(e, ServerMsg::error(ErrorCode::Unknown));
        // campos extras são ignorados
        let p = ServerMsg::from_json(r#"{"t":"peer_left","id":"ab","motivo":"x"}"#).unwrap();
        assert_eq!(p, ServerMsg::PeerLeft { id: pid("ab") });
        // cliente desconhecido no servidor = erro, não silêncio
        assert_eq!(
            ClientMsg::from_json(r#"{"t":"novidade"}"#),
            Err(ErrorCode::BadMessage)
        );
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(
            ClientMsg::from_json("não é json"),
            Err(ErrorCode::BadMessage)
        );
        let big = format!(r#"{{"t":"leave","x":"{}"}}"#, "a".repeat(MAX_MESSAGE_BYTES));
        assert_eq!(ClientMsg::from_json(&big), Err(ErrorCode::BadMessage));
        // id de par inválido
        let bad = r#"{"t":"signal","to":"../x","payload":{"kind":"bye"}}"#;
        assert_eq!(ClientMsg::from_json(bad), Err(ErrorCode::BadMessage));
        assert!(PeerId::new("").is_err());
        assert!(PeerId::new("a".repeat(33)).is_err());
    }

    #[test]
    fn peer_ids() {
        assert_eq!(
            PeerId::from_random(&[0x0a, 0xff, 0x00, 0x10]).as_str(),
            "0aff0010"
        );
        assert_eq!(
            PeerId::from_random(&[7; 64]).as_str().len(),
            PeerId::MAX_LEN
        );
        assert_eq!(PeerId::from_random(&[]).as_str(), "0");
    }

    #[test]
    fn chat_over_data_channel() {
        let m = PeerMsg::chat("  olá!  ", 1_700_000_000_000).unwrap();
        assert_eq!(
            m.to_json(),
            r#"{"t":"chat","text":"olá!","sent_at_ms":1700000000000}"#
        );
        assert_eq!(PeerMsg::from_json_checked(&m.to_json()).unwrap(), m);
        assert!(PeerMsg::chat("   ", 0).is_none());
        let long = PeerMsg::chat(&"a".repeat(1000), 0).unwrap();
        let PeerMsg::Chat(c) = &long else { panic!() };
        assert_eq!(c.text.len(), MAX_CHAT_CHARS);
        let too_long = format!(r#"{{"t":"chat","text":"{}"}}"#, "a".repeat(401));
        assert_eq!(
            PeerMsg::from_json_checked(&too_long),
            Err(ErrorCode::InvalidChat)
        );
        assert_eq!(
            PeerMsg::from_json_checked(r#"{"t":"chat","text":"  "}"#),
            Err(ErrorCode::InvalidChat)
        );
    }

    #[test]
    fn errors_have_portuguese_text() {
        assert!(ErrorCode::RoomFull.message_pt().contains('6'));
        assert!(ErrorCode::RoomFull.is_fatal());
        assert!(!ErrorCode::UnknownPeer.is_fatal());
        assert_eq!(ErrorCode::RateLimited.http_status(), 429);
        assert_eq!(
            ErrorCode::BadAccessCode.to_string(),
            "Código de acesso incorreto."
        );
    }

    #[test]
    fn version_window() {
        assert!(check_version(PROTOCOL_VERSION).is_ok());
        assert_eq!(check_version(0), Err(ErrorCode::VersionMismatch));
        assert_eq!(
            check_version(PROTOCOL_VERSION + 1),
            Err(ErrorCode::VersionMismatch)
        );
    }
}
