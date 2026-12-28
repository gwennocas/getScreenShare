# Código embutido

Cópias alteradas de dois projetos da CrabNebula, ambos sob MIT ou Apache-2.0.
Os arquivos de licença acompanham cada pasta. Só o Linux usa este código.

| Pasta | Origem | Revisão |
| --- | --- | --- |
| `qrtc` | <https://github.com/crabnebula-dev/qrtc> | `09fb521a6e9ca84b251d2361d0b55751b2e0ec2d` |
| `tauri-plugin-webrtc` | <https://github.com/crabnebula-dev/tauri-plugin-webrtc> (pasta `plugin`) | `5edeaa7863e0f7a8bbc8ac18cdc080a80470bb11` |

As dependências do `qrtc` que vivem no repositório original (`str0m`, `dimpl` e
`str0m-rust-crypto`) continuam vindo de lá, na mesma revisão.

## O que mudou

**`tauri-plugin-webrtc`**

- `src/native.rs` (novo): uma fonte em Rust entrega vídeo e áudio já codificados
  direto ao motor. A página fica só com uma faixa que representa a fonte.
- `guest-js/shim.js`: faixas nativas, prévia opcional, áudio recebido em estéreo
  e estatísticas da fonte nativa; a saída de som descansa quando não há conexão.
  `createOffer` pedido enquanto outra oferta entra em vigor espera a resposta
  dela; antes recebia de volta a oferta já usada, e a transmissão não voltava
  depois de o servidor cair.

**`qrtc`**

- `src/native/driver.rs`: aceita a meta de banda da fonte; escolhe o payload pelo
  perfil do H.264; aceita o SDP do LiveKit, que termina atributos com espaço (o
  espaço escondia o retorno `transport-cc`); envia de uma vez os pacotes já
  vencidos.
- `src/native/alarm.rs` (novo): despertador por `timerfd`. O relógio do tokio
  arredonda para o milissegundo seguinte, e isso cortava a banda medida pela
  metade.
- `src/native/audio.rs`: decodifica Opus em estéreo.

Para atualizar, copie a nova revisão por cima, reaplique as mudanças (elas
aparecem no `git log` desta pasta) e rode os testes:

```bash
cargo test --manifest-path vendor/qrtc/Cargo.toml --no-default-features --features turn-tls-ring --lib
```
