# Cliente Tauri

Esta pasta contém o shell Tauri desktop de getScreenShare, estável no Windows e experimental no Linux. Ele reutiliza o renderer LiveKit em `renderer/`, apresenta a interface Material 3 e usa o seletor de captura do WebView. No Windows, o loopback WASAPI com exclusão da árvore do Discord reutiliza o módulo do cliente Rust anterior. As configurações locais são protegidas com DPAPI e importadas do cliente egui ou do Electron.

No Linux, o AppImage de produção continua usando Electron/Chromium. O caminho Tauri experimental carrega `tauri-plugin-webrtc` no Rust: o plugin injeta uma API compatível com `RTCPeerConnection` sobre um motor WebRTC Rust, permitindo que o cliente LiveKit JS mantenha seu contrato. A captura de tela continua passando por `getDisplayMedia` e pelo portal de sessão Wayland. Esse plugin é recente; valide conexão, publicação e recepção LiveKit, captura no portal e câmera no ambiente de destino antes de distribuir ou trocar o app padrão.

## Desenvolvimento

Instale Node.js, Rust estável, as ferramentas C++ do Visual Studio no Windows e os pré-requisitos Tauri da sua distribuição Linux. Instale o Tauri CLI com `cargo install tauri-cli --version "^2" --locked`. Na raiz do repositório, rode `npm ci`. Use `npm run tauri:dev` no Windows ou `npm run tauri:linux:dev` no Linux. Para gerar um `.deb` Linux experimental, rode `npm run tauri:linux:build`.

`npm run tauri:prepare` copia o renderer para esta pasta e inclui o bundle UMD do LiveKit. O comando de desenvolvimento e a compilação de release executam essa preparação automaticamente.

## Recursos integrados

- Conexão ao servidor de tokens e ao LiveKit
- Compartilhamento e troca de tela ou janela pelo seletor do sistema
- Câmera, áudio recebido, estatísticas e codificação por GPU do WebView
- Áudio do computador via WASAPI com exclusão do Discord no Windows x64
- Áudio do computador via `parec` com PulseAudio/PipeWire no Linux
- WebRTC LiveKit no Linux via `tauri-plugin-webrtc` (experimental)
- Bandeja, instância única e atualização do instalador no Windows
- Importação de preferências do cliente egui no Windows

## Antes de publicar

Compile e execute em Windows e Linux. Valide captura e troca de fonte, câmera, transmissão LiveKit, áudio recebido, áudio WASAPI excluindo o Discord, bandeja, segunda instância, persistência das configurações, atualização e instalação limpa. O cliente Linux depende do portal de captura de tela da sessão Wayland.
