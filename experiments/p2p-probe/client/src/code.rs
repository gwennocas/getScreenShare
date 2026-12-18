//! Código copia-e-cola: SDP (JSON) -> deflate -> base64url. Sem servidor nenhum.
use anyhow::Result;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use std::io::{Read, Write};

pub fn encode(json: &str) -> String {
    let mut e = DeflateEncoder::new(Vec::new(), Compression::best());
    e.write_all(json.as_bytes()).unwrap();
    B64.encode(e.finish().unwrap())
}

pub fn decode(code: &str) -> Result<String> {
    let raw = B64.decode(code.trim())?;
    let mut s = String::new();
    DeflateDecoder::new(&raw[..]).read_to_string(&mut s)?;
    Ok(s)
}
