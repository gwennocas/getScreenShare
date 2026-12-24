# Cliente Tauri

Shell Tauri do getScreenShare, estável no Windows e experimental no Linux. A interface é a mesma do Electron, em `renderer/`.

No Windows, a captura usa o seletor do WebView2 e o áudio vem do loopback WASAPI, sem o Discord e seus processos filhos. As configurações são protegidas com DPAPI e importadas do cliente egui ou do Electron.

No Linux, o navegador embutido desenha só a interface. O resto é nativo:

| Parte | Como funciona |
| --- | --- |
| Tela | Portal ScreenCast e PipeWire (`src/linux/portal.rs`, `capture.rs`) |
| Câmera | PipeWire (`camera.rs`) |
| Vídeo | GStreamer: VA-API, NVENC ou processador (`encoder.rs`) |
| Áudio do computador | Cada programa ligado direto no PipeWire, menos os de voz (`audio.rs`) |
| WebRTC | Motor em Rust, embutido e alterado em [`vendor/`](vendor/README.md) |
| Servidor local | LiveKit e tokens no próprio computador (`livekit.rs`, `server.rs`) |

## Desenvolvimento

Instale Node.js, Rust estável e o Tauri CLI (`cargo install tauri-cli --version "^2" --locked`). No Windows, instale também as ferramentas C++ do Visual Studio. Na raiz do repositório, rode `npm ci` e depois `npm run tauri:dev` no Windows ou `npm run tauri:linux:dev` no Linux.

`npm run tauri:prepare` copia o renderer para esta pasta e inclui o LiveKit. Desenvolvimento e release fazem isso sozinhos.

## Linux

Dependências para compilar no Ubuntu 24.04, no Debian 13 e em derivados:

```bash
sudo apt install build-essential clang libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libpipewire-0.3-dev libspa-0.2-dev libclang-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-pipewire gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly
```

No Arch e derivados:

```bash
sudo pacman -S --needed base-devel clang webkit2gtk-4.1 libayatana-appindicator librsvg pipewire gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-plugins-ugly gst-plugin-pipewire gst-plugin-va
```

No Ubuntu e derivados, `npm run tauri:linux:build` gera o `.deb`. Nas outras, gere só o executável, que fica em `experiments/tauri-capture/target/release/getscreenshare-tauri`:

```bash
cd experiments/tauri-capture && cargo tauri build --no-bundle
```

É preciso ter um backend do portal que ofereça captura de tela (veja [Compartilhamento no Wayland](../../README.md#compartilhamento-no-wayland)). Para ver o que a captura e os encoders estão fazendo, abra o app pelo terminal com `GETSCREENSHARE_DEBUG=1`.

Os testes dos módulos nativos:

```bash
cargo test --features tauri/custom-protocol
```

## Antes de publicar

Compile e execute em Windows e Linux. Valide captura e troca de fonte, câmera, transmissão, áudio recebido e enviado, bandeja, segunda instância, persistência das configurações, atualização e instalação limpa. No Linux, confira também o encoder em uso em cada placa de vídeo: o cliente nativo só substitui o AppImage depois disso.
