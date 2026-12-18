# p2p-probe

Protótipo: salas P2P com **webrtc-rs** (sem LiveKit) + sinalizador em Rust no Cloudflare Workers.
Não mexe no app existente.

```
signaling/   Worker em Rust (workers-rs -> wasm). 1 sala = 1 Durable Object, WebSocket.
             Só repassa mensagens (não entende SDP). Máx. 6 pessoas por sala.
client/      Binário nativo `p2p-probe` (webrtc-rs 0.21): data channel + vídeo H.264 de teste.
```

O wasm existe SÓ no sinalizador (o Cloudflare Workers só executa JS/wasm). O cliente é Rust nativo.

## Rodar local (nada é publicado)
```
cd signaling && npx wrangler dev --local --port 8787     # sinalizador local
cd .. && cargo build --release
./target/release/p2p-probe room minhasala --video recv   # terminal 1
./target/release/p2p-probe room minhasala --video send   # terminal 2
```
Flags: `--video send|recv|none`, `--secs N`, `--signal ws://host:porta`, `--bind-ip`, `--stun`.
Em outra máquina: `--signal ws://IP_DO_SINALIZADOR:8787` (ou a URL do Worker, se um dia publicado).

## Código copia-e-cola (sem servidor, só STUN público)
```
p2p-probe manual-offer     # imprime um código (~570 caracteres); cole o código de resposta
p2p-probe manual-answer    # cola o código da oferta; imprime o código de resposta
```

## O que é medido
- RTT do data channel (ping/pong a cada 200 ms) em cada lado.
- Vídeo: fps, kbps e atraso vidro-a-vidro (relógio embutido nos pixels; só vale na MESMA máquina).

## Receptor no navegador (celular)
O próprio Worker serve a página `signaling/viewer.html` em `GET /`:
abra `https://<seu-worker>.workers.dev/?room=<código>` no celular; o emissor (`p2p-probe room <código> --video send --signal wss://<seu-worker>.workers.dev`) entra na mesma sala.
A página mostra o vídeo, fps/kbps/perda/jitter/RTT e um log de ICE para diagnóstico.
Ela responde os "ping" do emissor, então o RTT do data channel também aparece no PC.
Testado com Chromium headless (Playwright): 720p30, 0 perda, nas duas ordens de entrada na sala.
Mudar o Worker exige novo `wrangler deploy`.
