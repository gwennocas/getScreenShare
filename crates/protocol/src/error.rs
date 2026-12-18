//! Códigos de erro do protocolo, com o texto amigável em PT-BR que a UI mostra.

use serde::{Deserialize, Serialize};

/// Por que o servidor (ou um par) recusou algo. No fio vira uma string snake_case,
/// por exemplo `"room_full"`. Código desconhecido (servidor mais novo) vira [`ErrorCode::Unknown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Código de acesso errado ou vazio.
    BadAccessCode,
    /// Nome de sala fora das regras.
    InvalidRoom,
    /// Nome exibido fora das regras.
    InvalidName,
    /// Chat vazio ou com mais de 400 caracteres.
    InvalidChat,
    /// Já há [`crate::MAX_PEERS`] pessoas na sala.
    RoomFull,
    /// Muitas tentativas do mesmo IP.
    RateLimited,
    /// Versão do protocolo incompatível: atualizar o app.
    VersionMismatch,
    /// JSON inválido, mensagem grande demais ou fora de ordem.
    BadMessage,
    /// Mensagem antes do `join` ou `join` repetido.
    NotJoined,
    /// Destino de um `signal` não está na sala.
    UnknownPeer,
    /// Falha do lado do servidor.
    Internal,
    /// Código que esta versão não conhece.
    #[serde(other)]
    Unknown,
}

impl ErrorCode {
    /// Texto para a pessoa, em português.
    pub fn message_pt(self) -> &'static str {
        match self {
            Self::BadAccessCode => "Código de acesso incorreto.",
            Self::InvalidRoom => {
                "O nome da sala pode ter letras, números, espaço, - e _ (até 64 caracteres)."
            }
            Self::InvalidName => "Nome inválido.",
            Self::InvalidChat => "A mensagem precisa ter de 1 a 400 caracteres.",
            Self::RoomFull => "A sala está cheia (máximo de 6 pessoas).",
            Self::RateLimited => "Muitas tentativas. Espere um minuto.",
            Self::VersionMismatch => {
                "Versão do app incompatível com o servidor. Atualize o getScreenShare."
            }
            Self::BadMessage => "Mensagem inválida.",
            Self::NotJoined => "Entre na sala antes de enviar mensagens.",
            Self::UnknownPeer => "Essa pessoa não está mais na sala.",
            Self::Internal => "Erro no servidor. Tente de novo.",
            Self::Unknown => "Erro desconhecido.",
        }
    }

    /// `true` se o servidor fecha a conexão depois deste erro (a UI volta ao lobby).
    pub fn is_fatal(self) -> bool {
        matches!(
            self,
            Self::BadAccessCode
                | Self::InvalidRoom
                | Self::InvalidName
                | Self::RoomFull
                | Self::RateLimited
                | Self::VersionMismatch
        )
    }

    /// Código HTTP equivalente, para quando o servidor recusa antes do WebSocket.
    pub fn http_status(self) -> u16 {
        match self {
            Self::BadAccessCode => 401,
            Self::RoomFull => 409,
            Self::RateLimited => 429,
            Self::VersionMismatch => 426,
            Self::Internal | Self::Unknown => 500,
            _ => 400,
        }
    }
}

impl core::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.message_pt())
    }
}

impl std::error::Error for ErrorCode {}
