# getScreenShare

App de desktop para compartilhar a tela em tempo real, com Tauri no Windows, Electron no Linux e WebRTC (LiveKit).
Cada pessoa entra numa sala pelo nome, escolhe uma tela ou janela e os participantes assistem em tempo real. A latência depende da rede, do codec e do dispositivo.

## Cliente desktop

O cliente Windows usa Tauri. No Linux há dois:

- **Electron (estável):** o AppImage, com Chromium dentro.
- **Tauri (experimental):** sem Chromium. A tela, a câmera e o som vêm direto do PipeWire, o vídeo é codificado pelo GStreamer (na placa de vídeo quando há VA-API ou NVENC) e o WebRTC roda em Rust. O WebKitGTK do sistema desenha só a interface. Ele substitui o Electron depois de validado em computadores reais.

A shell Tauri fica em [`experiments/tauri-capture`](experiments/tauri-capture/README.md).

O estilo do app muda em **Configurações → Aparência**. O Gruber Darker usa as cores do [gruber-darker-theme](https://github.com/rexim/gruber-darker-theme), de rexim (licença MIT).

Durante o compartilhamento, use **Trocar tela** para escolher outra tela ou janela sem parar a transmissão. Confirme a nova fonte no seletor; o áudio, a câmera e a qualidade atual são mantidos. No Wayland, a escolha acontece no portal do sistema. Se cancelar a escolha ou a nova captura falhar, a fonte atual continua sendo transmitida.

O botão **X** esconde a janela na bandeja do sistema e mantém a sala, a tela, a câmera e o áudio funcionando. Clique no ícone da bandeja ou em **Abrir getScreenShare** no menu dele para voltar. Para encerrar o aplicativo e a transmissão, escolha **Sair** nesse menu. Se o ícone da bandeja não puder ser criado, o **X** fecha normalmente.

O app mantém uma única instância por perfil. Abrir o executável ou o atalho novamente restaura a janela existente, mesmo se ela estiver na bandeja, sem criar outra sala ou outro ícone.

Na sala, **Ligar câmera** permite escolher uma câmera disponível e publicá-la ao lado das telas. Se uma câmera não aparecer na lista, use **Detectar outras câmeras** para autorizar o acesso e atualizar os dispositivos. A câmera pode continuar ligada enquanto você compartilha a tela. **Desligar câmera** interrompe a captura; o microfone não é ativado.

Na sala, use **+ / −** nos controles de cada vídeo para ajustar o zoom e a seta circular para voltar ao tamanho original. O chat envia mensagens aos participantes conectados à sala. Na entrada, **Salas recentes** mostra até oito salas usadas neste dispositivo para reentrar rapidamente.

## Instalar

Baixe a versão desejada em [Releases](https://github.com/gwennocas/getScreenShare/releases).

- **Windows x64:** execute `getScreenShare-Tauri-Setup-vVERSÃO.exe`.
- **Linux x64:** baixe `getScreenShare-vVERSÃO-linux-x86_64.AppImage`, permita a execução nas propriedades do arquivo e abra-o. Pelo terminal, use `chmod +x getScreenShare-*.AppImage` e execute o arquivo baixado. Algumas distribuições precisam do pacote de compatibilidade do FUSE 2 para abrir AppImages.
- **Linux x64, cliente experimental:** ainda não é publicado nas releases. Para experimentar, [compile o cliente](experiments/tauri-capture/README.md#linux).
- **Nix e NixOS, cliente experimental:** na pasta do repositório, rode `nix run .`. Veja o que o sistema precisa ter [nas instruções para Nix](experiments/tauri-capture/README.md#nix-e-nixos).

Na primeira execução, configure a URL do servidor de tokens e o código de acesso em **Configurações → Geral → Conexão**.

| Recurso | Windows x64 | Linux x64 (Electron) | Linux x64 (Tauri) |
| --- | --- | --- | --- |
| Tela e janela | Seletor do sistema | Seletor do sistema e portal no Wayland | Portal do sistema |
| Câmera | Disponível | Disponível | Disponível |
| Codificação por GPU | Conforme WebView2, driver e codec | VA-API, conforme Chromium, driver e codec | VA-API ou NVENC, conforme driver e GStreamer |
| Áudio do computador | WASAPI com exclusão do Discord | Monitor de saída via PulseAudio/PipeWire | PipeWire, sem o Discord |
| Servidor no próprio computador | Não | Não | Experimental |
| Atualização pelo aplicativo | Disponível | Instalação manual da nova versão | Instalação manual da nova versão |

O seletor de captura Wayland depende do backend de portal correspondente. A captura e a transmissão no Electron ainda devem ser validadas em cada ambiente Wayland e com codificação por GPU.

## Rodar durante o desenvolvimento

1. Instale Node.js (versão LTS) e rode `npm ci` na raiz do repositório.
2. No Windows, instale Rust estável, o Tauri CLI e os pré-requisitos de compilação; rode `npm run tauri:dev`.
3. No Linux, rode `npm run electron:dev` para o app estável ou `npm run tauri:linux:dev` para experimentar a shell Tauri.
4. Configure um servidor de tokens conforme as instruções abaixo, ou obtenha a URL e o código de acesso de quem já hospeda um. Informe ambos em **Configurações → Geral → Conexão**.

Para testar a transmissão, abra o app em dois computadores, entre na mesma sala nos dois e compartilhe a tela em um deles. Deixe "Compartilhar o áudio do computador" desmarcado se os computadores reproduzirem o mesmo áudio no ambiente, para evitar retorno.

## Usar com amigos: servidor de tokens

O vídeo passa pelo [LiveKit](https://livekit.io), e um servidor pequeno, na pasta `server/`, guarda a chave dele e entrega a cada pessoa um token para entrar na sala. A chave nunca fica no app: quem usa só precisa do endereço do servidor e de um código de acesso.

Basta uma pessoa do grupo hospedar. O mesmo código roda no Cloudflare Workers ou no Node; escolha um dos dois. Antes, crie um projeto no [LiveKit Cloud](https://cloud.livekit.io) e copie `server/.env.example` para `server/.env`, com as chaves do projeto (**Settings → Keys**) e um código de acesso longo.

### No Cloudflare Workers

É o caminho recomendado: funciona no plano grátis e responde na hora, porque não suspende o serviço quando ninguém está usando. Você precisa de uma conta na Cloudflare e do Node.js.

```bash
cd server
npx wrangler login
npx wrangler deploy --secrets-file .env
```

No fim, o terminal mostra o endereço, parecido com `https://getscreenshare-tokens.SEU-NOME.workers.dev`. Para publicar uma versão nova depois, rode só `npx wrangler deploy`; para trocar o código de acesso, `npx wrangler secret put ACCESS_CODE`.

### No Render ou em outro computador com Node

Com o Node.js 20.12 ou mais novo, rode `npm start` dentro de `server/` (porta 8787 por padrão).

Para o Render, este projeto inclui o `render.yaml`: envie o repositório para o GitHub, escolha **New + → Blueprint** no Render e informe as variáveis pedidas. O plano grátis suspende o serviço depois de 15 minutos sem uso, e a primeira conexão seguinte pode levar cerca de um minuto.

### No seu próprio computador (experimental)

No Windows (instalador Tauri) e no cliente Tauri para Linux, ligue **Usar este computador como servidor** em Configurações. Nada fica publicado na internet: o app roda o LiveKit e assina os acessos na sua máquina. Na primeira vez ele baixa o LiveKit oficial (cerca de 21 MB, licença Apache 2.0) e confere o arquivo antes de usar.

Clique em **Copiar convite** e mande o link. Quem recebe abre no navegador, no computador ou no celular, ou cola no campo da sala do app. Para o app aceitar o convite, a pessoa precisa desta versão ou de uma mais nova.

- Na mesma rede, basta o convite. Se ele não abrir, libere no firewall as portas 8787 (TCP) e 7882 (UDP). No Windows, aceite o aviso do firewall quando ele aparecer.
- De fora, use uma VPN como a Tailscale nos dois lados e escolha essa rede antes de copiar o convite. A conexão da página é HTTP comum, então não abra as portas direto para a internet.
- Seu computador envia o vídeo para cada pessoa que assiste. Com 8 Mb/s e quatro pessoas, são 32 Mb/s de envio.
- A sala acaba quando você fecha o app. Desligar a opção troca o código, e os convites antigos param de valer.

### Conectar o app

Abra **Configurações → Geral → Conexão**, cole o endereço do servidor (sem `/token`) e o código de acesso e clique em **Testar servidor**. Se preferir conferir pelo navegador, o endereço com `/health` no fim deve responder `{"ok":true}`.

O servidor recusa nomes de sala fora do padrão e limita cada endereço a 30 pedidos por minuto. Nunca publique o `.env` nem envie o API Secret aos seus amigos.

### Assistir pelo celular

Abra o endereço do servidor no navegador do telefone e entre com o nome da sala e o código de acesso. Dá para assistir, ouvir e usar o chat; o token do celular não permite transmitir. A página busca o cliente do LiveKit no jsDelivr, então o telefone precisa de internet.

## App Android

A pasta `android/` tem um app para assistir às telas da sala e transmitir a tela do celular (Android 8 ou mais novo, arm64). É Kotlin nativo porque a captura de tela do Android (MediaProjection) e o SDK do LiveKit são Java/Kotlin, e o navegador do celular não consegue transmitir.

Cole o convite da sala no campo do servidor, ou informe o endereço, o código e a sala. Ainda não há chat nem envio do som do celular. O app não pede microfone e toca o som como mídia comum, então não disputa o áudio com uma ligação.

O APK de teste é gerado pelo workflow **Android** (aba Actions). Para compilar no computador: JDK 17, Android SDK 35 e Gradle 8.9, depois `gradle -p android assembleDebug`.

## Gerar o instalador

Rode `npm run tauri:build` no Windows para gerar o instalador NSIS. No Linux, `npm run dist:linux` gera o AppImage Electron estável em `dist/`; `npm run tauri:linux:build` gera um pacote `.deb` experimental para validar a shell Tauri. Depois de instalar, configure a URL do servidor de tokens e o código de acesso. Nenhum arquivo `.env` é necessário no computador de quem usa o app.

### Atualizar o app

**No Windows instalado**, abra **Configurações → Atualizações** e toque em **Verificar atualizações**. Se houver uma versão nova, toque em **Baixar atualização**. Quando o download terminar, toque em **Reiniciar e instalar**. O app também verifica atualizações ao abrir, mas só baixa e instala depois desses cliques.

**No Linux**, baixe o AppImage da nova versão em Releases e substitua o arquivo anterior. As configurações ficam no perfil do usuário.

### Publicar uma versão

1. Atualize a versão em `package.json`, `package-lock.json`, `experiments/tauri-capture/Cargo.toml` e `experiments/tauri-capture/tauri.conf.json`; execute `npm test`, compile o Tauri no Windows e gere o AppImage Electron no Linux.
2. No GitHub, crie uma release com a tag `vVERSÃO`, apontando para o commit da versão.
3. Ao publicar a release, o workflow `.github/workflows/release.yml` gera o instalador Tauri do Windows e o AppImage Electron do Linux. Acompanhe a execução na aba **Actions**; os downloads ficam prontos quando o workflow terminar.

O workflow usa o token automático do GitHub Actions para anexar os pacotes à release publicada.

### Compartilhamento no Wayland

Em uma sessão Wayland, clique em **Compartilhar tela** e depois em **Começar a compartilhar**. Escolha a tela ou janela no seletor do sistema (PipeWire/xdg-desktop-portal). É necessário ter um backend do portal instalado para seu ambiente de desktop.

#### Preparar o portal

Instale PipeWire, WirePlumber, `xdg-desktop-portal` e o backend do seu desktop: `xdg-desktop-portal-hyprland` no Hyprland, `xdg-desktop-portal-gnome` no GNOME ou `xdg-desktop-portal-kde` no KDE Plasma. Mantenha também o backend de seleção de arquivos usado pelo seu desktop.

Se o backend foi instalado com a sessão já aberta, reinicie a sessão ou reinicie os serviços de portal. No Hyprland:

```sh
systemctl --user restart xdg-desktop-portal-hyprland.service
systemctl --user restart xdg-desktop-portal.service
```

Se nem o navegador abrir o seletor de compartilhamento, consulte os logs:

```sh
journalctl --user -b -u xdg-desktop-portal -u xdg-desktop-portal-hyprland
```

A mensagem `No such interface org.freedesktop.portal.ScreenCast` indica que o portal não carregou o suporte à captura. Confira o backend instalado e se o ambiente da sessão contém `XDG_CURRENT_DESKTOP` e `WAYLAND_DISPLAY`. Veja também a [documentação de compartilhamento do Hyprland](https://wiki.hypr.land/useful-utilities/screen-sharing/).

### Áudio do computador

Ao marcar **Compartilhar o áudio do computador**, no Windows o app captura o loopback pelo WASAPI e exclui o Discord e seus processos filhos. O recurso exige Windows x64, Discord aberto e Windows 10 versão 2004 ou mais recente. No cliente Tauri para Linux, o app soma direto do PipeWire o que cada programa toca, menos o Discord e o próprio getScreenShare; não precisa instalar nada além do PipeWire. No AppImage do Linux, instale `pulseaudio-utils` e mantenha PulseAudio ou PipeWire com `pipewire-pulse` ativo. Ali o app captura a saída padrão pelo monitor PulseAudio (`parec`). Essa captura inclui todo o som reproduzido na saída padrão, inclusive áudio do Discord e dos participantes da sala; use fones para evitar retorno. Se a captura não iniciar, a tela continua sendo compartilhada sem áudio.

## Onde mexer na responsividade

- Configurações do app: codec (H.264, VP8, VP9), simulcast, reduzir atraso de reprodução.
- `renderer/js/settings.js`: resolução, fps e bitrate de cada qualidade.
- `renderer/js/app.js`, em `startShare()`: `contentHint` e `degradationPreference`. Em `addTile()`: `jitterBufferTarget`.

## Estatísticas e codificação por placa de vídeo

Em cada tela recebida, o botão de informação alterna entre resumo, detalhes completos e escondido. Enquanto você compartilha, o painel "Seu envio" mostra, entre outras coisas:

- Codificação: "placa de vídeo" ou "processador". Vem do sinal `powerEfficientEncoder` do navegador.
- Encoder: o nome da implementação em uso (por exemplo, `OpenH264` é por software).
- Limite: o que está segurando a qualidade (processador ou internet).

O app prioriza H.264 High quando o WebView anuncia suporte a esse perfil, preservando os demais para compatibilidade com o servidor. O painel "Seu envio" mostra o perfil negociado e o encoder informado pelo navegador. O LiveKit está fixado na versão 2.23.0 porque a configuração de preferência usa seu evento de criação do sender e o acesso ao transceiver do transporte.

No cliente Tauri para Linux, o app testa os encoders do GStreamer nesta ordem: VA-API (AMD e Intel), NVENC (NVIDIA) e processador. O painel "Seu envio" mostra qual ficou em uso. Com AMD, algumas distribuições separam a codificação H.264 do driver principal; o comando `vainfo` precisa listar `VAProfileH264High` com `VAEntrypointEncSlice`.

Se aparecer "processador", teste desligar o simulcast nas configurações e compartilhar de novo. A disponibilidade geral da GPU não garante que o perfil negociado ou a configuração de transmissão possam usar hardware.

## Estrutura

- `experiments/tauri-capture/src/`: shell Tauri, bandeja, áudio WASAPI e comandos nativos
- `experiments/tauri-capture/src/linux/`: captura, codificação, áudio, câmera e servidor local no Linux
- `renderer/`: interface (`index.html`, `style.css`, `js/`, `fonts/`)
- `scripts/prepare-tauri-frontend.js`: prepara o renderer e copia o bundle LiveKit
- `test/`: testes do renderer e da lógica de captura
- `.github/workflows/release.yml`: builds Tauri para Windows e Linux, e Electron para Linux
- `server/`: servidor de tokens
- `flake.nix` e `nix/`: cliente Linux nativo para Nix
- `build/`: ícone do app
