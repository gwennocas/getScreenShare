# gss-audio

Áudio do getScreenShare em Rust puro.

- `capture` (Windows 10 2004+): som do computador via WASAPI process loopback, sem o Discord e os processos filhos dele. Para sozinho se o Discord fechar.
- `discord`: acha o PID raiz do Discord (estável, PTB ou Canary; recusa se houver mais de um).
- `codec`: Opus 48 kHz estéreo, quadros de 20 ms, com [`opus-rs`](https://crates.io/crates/opus-rs) (porta em Rust do libopus 1.6; sem C nem cmake).
- `mixer`: soma o áudio de cada pessoa com volume próprio (0 a 2) e toca no dispositivo padrão (cpal). Converte para a taxa do dispositivo (44,1 kHz, 96 kHz...) com [`rubato`](https://crates.io/crates/rubato), Rust puro.

Teste manual (grava 10 s, passa pelo Opus, grava dois `.wav`, mostra níveis; `--tocar` toca o resultado):

    cargo run --release --bin gss-audio-test -- --tocar C:\caminho\de\saida

Testes: `cargo test` (e `cargo test -- --ignored` com áudio e Discord abertos).
