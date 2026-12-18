//! Regras de nome, sala, código de acesso e chat, iguais às do app atual
//! (`renderer/js/app.js` e `server/mobile/mobile.js`).
//!
//! - Sala: espaços repetidos viram um, sem espaços nas pontas; só letras, números,
//!   espaço, `-` e `_`; de 1 a 64 caracteres.
//! - Nome: espaços repetidos viram um, sem espaços nas pontas, cortado em 40
//!   caracteres; vazio vira "Convidado".
//! - Chat: sem espaços nas pontas, de 1 a 400 caracteres.
//!
//! "Caractere" aqui é um `char` (ponto de código Unicode), como `\p{L}` com a flag `u`
//! no JS. O JS cortava nomes e chat em unidades UTF-16; a diferença só aparece com
//! emojis e é a favor do usuário.

use crate::error::ErrorCode;

/// Tamanho máximo do nome da sala, em caracteres.
pub const MAX_ROOM_CHARS: usize = 64;
/// Tamanho máximo do nome exibido, em caracteres.
pub const MAX_NAME_CHARS: usize = 40;
/// Tamanho máximo de uma mensagem de chat, em caracteres.
pub const MAX_CHAT_CHARS: usize = 400;
/// Tamanho máximo do código de acesso, em bytes.
pub const MAX_ACCESS_CODE_BYTES: usize = 128;
/// Nome usado quando a pessoa não digita nenhum.
pub const DEFAULT_NAME: &str = "Convidado";

/// Junta espaços em branco repetidos num espaço só e tira os das pontas
/// (o `replace(/\s+/g, ' ').trim()` do JS).
pub fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

fn is_room_char(c: char) -> bool {
    c.is_alphabetic() || c.is_numeric() || c == ' ' || c == '-' || c == '_'
}

/// Normaliza e valida o nome da sala. Devolve o nome que deve ir no protocolo.
pub fn normalize_room(input: &str) -> Result<String, ErrorCode> {
    let room = collapse_whitespace(input);
    let len = room.chars().count();
    if len == 0 || len > MAX_ROOM_CHARS || !room.chars().all(is_room_char) {
        return Err(ErrorCode::InvalidRoom);
    }
    Ok(room)
}

/// `true` se `room` já está normalizado e válido (o que o servidor deve exigir).
pub fn is_valid_room(room: &str) -> bool {
    normalize_room(room).is_ok_and(|r| r == room)
}

/// Normaliza o nome exibido: nunca falha, nome vazio vira [`DEFAULT_NAME`].
pub fn normalize_name(input: &str) -> String {
    let name = collapse_whitespace(input);
    let name = truncate_chars(&name, MAX_NAME_CHARS).trim_end();
    if name.is_empty() {
        DEFAULT_NAME.to_owned()
    } else {
        name.to_owned()
    }
}

/// `true` se `name` já está normalizado (não vazio, até 40, sem espaços extras e
/// sem caracteres de controle).
pub fn is_valid_name(name: &str) -> bool {
    !name.chars().any(char::is_control) && normalize_name(name) == name
}

/// Confere só o formato do código de acesso (a comparação com o segredo é do servidor).
pub fn validate_access_code(code: &str) -> Result<(), ErrorCode> {
    if code.is_empty() || code.len() > MAX_ACCESS_CODE_BYTES {
        return Err(ErrorCode::BadAccessCode);
    }
    Ok(())
}

/// Prepara um texto de chat para envio: tira espaços das pontas e corta em 400
/// caracteres, como o campo do app. Devolve `None` se ficar vazio.
pub fn clean_chat(input: &str) -> Option<String> {
    let text = truncate_chars(input.trim(), MAX_CHAT_CHARS).trim_end();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Valida um chat recebido: rejeita vazio, só espaços ou mais de 400 caracteres.
pub fn validate_chat(text: &str) -> Result<(), ErrorCode> {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > MAX_CHAT_CHARS {
        return Err(ErrorCode::InvalidChat);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_rules_match_app() {
        assert_eq!(
            normalize_room("  minha   sala_1 - x ").unwrap(),
            "minha sala_1 - x"
        );
        assert_eq!(normalize_room("Ação ÜBER 日本").unwrap(), "Ação ÜBER 日本");
        assert_eq!(normalize_room(&"a".repeat(64)).unwrap().len(), 64);
        assert_eq!(
            normalize_room("é".repeat(64).as_str())
                .unwrap()
                .chars()
                .count(),
            64
        );
        assert_eq!(normalize_room(&"a".repeat(65)), Err(ErrorCode::InvalidRoom));
        for bad in ["", "   ", "a/b", "sala!", "a.b", "😀", "a\u{0}b", "../x"] {
            assert_eq!(normalize_room(bad), Err(ErrorCode::InvalidRoom), "{bad:?}");
        }
        assert!(is_valid_room("sala 1"));
        assert!(!is_valid_room(" sala 1"));
        assert!(!is_valid_room("sala  1"));
    }

    #[test]
    fn name_rules_match_app() {
        assert_eq!(normalize_name(""), "Convidado");
        assert_eq!(normalize_name("   \t\n "), "Convidado");
        assert_eq!(normalize_name("  Gwen   N. "), "Gwen N.");
        assert_eq!(normalize_name(&"x".repeat(50)), "x".repeat(40));
        // corte no 40º caractere não deixa espaço sobrando no fim
        let s = format!("{} y", "x".repeat(39));
        assert_eq!(normalize_name(&s), "x".repeat(39));
        // multibyte não quebra no meio
        assert_eq!(normalize_name(&"ç".repeat(41)).chars().count(), 40);
        assert!(is_valid_name("Gwen"));
        assert!(is_valid_name("Convidado"));
        assert!(!is_valid_name(""));
        assert!(!is_valid_name(" Gwen"));
        assert!(!is_valid_name(&"x".repeat(41)));
    }

    #[test]
    fn access_code_format() {
        assert!(validate_access_code("segredo").is_ok());
        assert_eq!(validate_access_code(""), Err(ErrorCode::BadAccessCode));
        assert_eq!(
            validate_access_code(&"a".repeat(129)),
            Err(ErrorCode::BadAccessCode)
        );
    }

    #[test]
    fn chat_rules() {
        assert_eq!(clean_chat("  oi  ").as_deref(), Some("oi"));
        assert_eq!(clean_chat("   "), None);
        assert_eq!(clean_chat(&"a".repeat(500)).unwrap().len(), 400);
        assert_eq!(clean_chat(&"😀".repeat(401)).unwrap().chars().count(), 400);
        assert!(validate_chat("oi").is_ok());
        assert!(validate_chat(&"a".repeat(400)).is_ok());
        assert_eq!(validate_chat(&"a".repeat(401)), Err(ErrorCode::InvalidChat));
        assert_eq!(validate_chat(" \n "), Err(ErrorCode::InvalidChat));
    }
}
