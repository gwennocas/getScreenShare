# gss-protocol

Mensagens da sala do getScreenShare 100% Rust: entrada, presença, sinalização WebRTC
(com perfect negotiation), estado de mídia, chat e erros. Só `serde` + `serde_json`;
compila em nativo e em `wasm32-unknown-unknown` (Worker da Cloudflare).

## Como usar

```toml
# Cargo.toml de outro crate (caminho relativo ao crate que usa)
gss-protocol = { path = "../../crates/protocol" }
```

- **Sinalizador (Worker)**: `ClientMsg::from_json(&texto)`; no `Join`, chame `join.check()`
  e depois compare `access_code` com o segredo em tempo constante. Responda
  `ServerMsg::Welcome { .. }` ou `ServerMsg::error(code)` e feche se `code.is_fatal()`.
  Gere ids com `PeerId::from_random(&bytes)`. Limite: `MAX_PEERS` (6). `PING_JSON`/`PONG_JSON`
  servem para o auto-resposta do Durable Object.
- **App desktop / rtc**: `ClientMsg::join(nome, sala, codigo, Role::Participant)` já normaliza
  (nome vazio vira "Convidado"). Para cada par, `Negotiation::new(&meu_id, &id_dele)` e
  `on_description(tipo, signaling_stable)` dizem se aplica, faz rollback ou ignora.
  `SessionDescription` e `IceCandidate` têm o mesmo JSON do `webrtc` 0.21 e do navegador.
- **Chat**: `PeerMsg::chat(texto, agora_ms)` no data channel `DATA_CHANNEL_LABEL`;
  quem recebe usa `PeerMsg::from_json_checked` (máx. 400 caracteres).
- **Celular (JS)**: o formato no fio está nos testes de `src/lib.rs` (`wire_format_is_stable`).

## Regras (iguais ao app atual)

- Sala: letras, números, espaço, `-` e `_`, de 1 a 64 caracteres, espaços extras removidos.
- Nome: até 40 caracteres (o limite do app atual), espaços extras removidos, vazio vira "Convidado".
- Chat: 1 a 400 caracteres.
- Versão: `PROTOCOL_VERSION` vai no `join` e no `welcome`; o servidor recusa fora de
  `MIN_COMPATIBLE_VERSION..=PROTOCOL_VERSION`. Tipos e códigos novos chegam como
  `Unknown` em clientes antigos, sem quebrar.

## Testes

Enquanto não há workspace na raiz:

```sh
cargo test --manifest-path crates/protocol/Cargo.toml
cargo clippy --manifest-path crates/protocol/Cargo.toml --all-targets -- -D warnings
cargo build --manifest-path crates/protocol/Cargo.toml --target wasm32-unknown-unknown
```
