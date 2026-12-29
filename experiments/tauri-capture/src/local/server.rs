//! Servidor local experimental: este computador entrega os tokens, a página do
//! celular e a sala, sem nada publicado na internet. Tudo passa por uma porta
//! só, menos a mídia; o LiveKit fica atrás dela e ninguém o alcança direto.
//!
//! As regras dos tokens são as mesmas de `server/app.js`.

use super::{
    livekit::{self, LiveKit},
    secrets,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as BASE64, Engine};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::HashMap,
    net::{IpAddr, Ipv4Addr},
    ops::Range,
    path::PathBuf,
    sync::{
        atomic::{AtomicU32, AtomicU8, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

/// Nome da chave no LiveKit. O segredo dela é sorteado a cada execução.
pub const KEY: &str = "local";

const PORTS: Range<u16> = 8787..8797;
/// O LiveKit manda um pedido de entrada inteiro no endereço, por isso o tamanho.
const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: usize = 4096;
const MAX_CONNECTIONS: usize = 128;
const PATIENCE: Duration = Duration::from_secs(10);
const MINUTE: Duration = Duration::from_secs(60);
const TOKENS_PER_MINUTE: usize = 30;
const TOKEN_SECONDS: u64 = 2 * 60 * 60;
/// Tempo sem ninguém até desligar o LiveKit. Ele volta sozinho em um instante.
const REST_AFTER: Duration = Duration::from_secs(5 * 60);

const LIBRARY: &str = "/livekit-client.umd.js";

macro_rules! mobile {
    ($name:literal) => {
        include_bytes!(concat!("../../../../server/mobile/", $name)).as_slice()
    };
}
/// O visualizador para celular, o mesmo do servidor de tokens.
const FILES: [(&str, &str, &[u8]); 4] = [
    (
        "/mobile.js",
        "text/javascript; charset=utf-8",
        mobile!("mobile.js"),
    ),
    (
        "/mobile.css",
        "text/css; charset=utf-8",
        mobile!("mobile.css"),
    ),
    ("/contours.svg", "image/svg+xml", mobile!("contours.svg")),
    ("/bricolage.woff2", "font/woff2", mobile!("bricolage.woff2")),
];
const INDEX: &str = include_str!("../../../../server/mobile/index.html");
const HEADERS: &str = include_str!("../../../../server/mobile/_headers");

// ---------------------------------------------------------------- redes

/// Uma rede por onde outra pessoa chega a este computador.
#[derive(Debug, Clone, PartialEq)]
struct Network {
    label: &'static str,
    ip: Ipv4Addr,
}

/// Interfaces de contêineres e máquinas virtuais, que não levam a ninguém.
const VIRTUAL: [&str; 15] = [
    "vEthernet (WSL",
    "vEthernet (Default Switch",
    "VirtualBox",
    "VMware",
    "docker", "br-", "veth", "virbr", "vnet", "lxc", "lxdbr", "podman", "vboxnet", "vmnet",
    "waydroid",
];

fn label(interface: &str, ip: Ipv4Addr) -> &'static str {
    // No Windows os nomes vêm como "Tailscale" ou "ZeroTier One [...]".
    let interface = interface.to_lowercase();
    let named = |prefixes: &[&str]| prefixes.iter().any(|p| interface.starts_with(p));
    let [a, b, ..] = ip.octets();
    if named(&["tailscale"]) {
        "Tailscale"
    } else if named(&["zt", "zerotier"]) {
        "ZeroTier"
    } else if named(&["tun", "tap", "wg", "ppp"])
        || interface.contains("vpn")
        || (a == 100 && (64..128).contains(&b))
    {
        "VPN"
    } else {
        "Rede local"
    }
}

/// As redes úteis, a Tailscale primeiro (chega de qualquer lugar), e o nome das interfaces a ignorar.
fn networks() -> (Vec<Network>, Vec<String>) {
    let (mut networks, mut ignored) = (Vec::new(), Vec::new());
    for interface in if_addrs::get_if_addrs().unwrap_or_default() {
        if VIRTUAL.iter().any(|p| interface.name.starts_with(p)) {
            ignored.push(interface.name);
        } else if let IpAddr::V4(ip) = interface.ip() {
            if !ip.is_loopback() && !ip.is_link_local() {
                let label = label(&interface.name, ip);
                networks.push(Network { label, ip });
            }
        }
    }
    networks.sort_by_key(|network| (network.label != "Tailscale", network.label != "Rede local"));
    ignored.dedup();
    (networks, ignored)
}

// ---------------------------------------------------------------- Tailscale

/// "on" (conectado), "off" (só instalado) ou "missing".
#[tauri::command]
pub fn tailscale_status() -> &'static str {
    if networks().0.iter().any(|network| network.label == "Tailscale") {
        return "on";
    }
    #[cfg(windows)]
    let installed = std::env::var_os("ProgramFiles")
        .is_some_and(|dir| std::path::Path::new(&dir).join(r"Tailscale\tailscale.exe").exists());
    #[cfg(not(windows))]
    let installed = ["/usr/bin/tailscale", "/run/current-system/sw/bin/tailscale"]
        .iter()
        .any(|path| std::path::Path::new(path).exists());
    if installed { "off" } else { "missing" }
}

/// Abre no navegador o download ou a lista de computadores. Só endereços fixos.
#[tauri::command]
pub fn tailscale_open(share: bool) -> Result<(), String> {
    let url = if share {
        "https://login.tailscale.com/admin/machines"
    } else {
        "https://tailscale.com/download"
    };
    let opener = if cfg!(windows) { "explorer" } else { "xdg-open" };
    std::process::Command::new(opener)
        .arg(url)
        .spawn()
        .map(drop)
        .map_err(|error| format!("Não foi possível abrir o navegador: {error}"))
}

// ---------------------------------------------------------------- HTTP

struct Request {
    method: String,
    path: String,
    /// Como quem pediu chama este computador.
    host: Option<String>,
    websocket: bool,
    /// Onde o cabeçalho termina e o tamanho do corpo que vem depois.
    end: usize,
    length: usize,
}

impl Request {
    /// `None` enquanto o cabeçalho não chegou inteiro.
    fn parse(bytes: &[u8]) -> Result<Option<Self>, httparse::Error> {
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut request = httparse::Request::new(&mut headers);
        let httparse::Status::Complete(end) = request.parse(bytes)? else {
            return Ok(None);
        };
        let header = |name: &str| {
            request
                .headers
                .iter()
                .find(|header| header.name.eq_ignore_ascii_case(name))
                .and_then(|header| std::str::from_utf8(header.value).ok())
        };
        let path = request.path.unwrap_or("/");
        Ok(Some(Self {
            method: request.method.unwrap_or_default().into(),
            path: path.split('?').next().unwrap_or(path).into(),
            host: header("host")
                .filter(|host| {
                    !host.is_empty()
                        && host
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
                })
                .map(Into::into),
            websocket: header("upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket")),
            end,
            length: header("content-length")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
        }))
    }

    async fn read(socket: &mut TcpStream, buffer: &mut Vec<u8>) -> Option<Self> {
        while buffer.len() < MAX_HEAD {
            if socket.read_buf(buffer).await.ok()? == 0 {
                return None;
            }
            if let Some(request) = Self::parse(buffer).ok()? {
                return Some(request);
            }
        }
        None
    }
}

/// O mesmo pedido, mas para uma conexão que acaba com a resposta. Sem isso o
/// navegador mandaria os próximos por ela, e eles cairiam no LiveKit.
fn once(head: &[u8]) -> Vec<u8> {
    let head = String::from_utf8_lossy(head);
    let mut lines: Vec<_> = head
        .trim_end()
        .split("\r\n")
        .filter(|line| !line.to_ascii_lowercase().starts_with("connection:"))
        .collect();
    lines.extend(["connection: close", "", ""]);
    lines.join("\r\n").into_bytes()
}

struct Reply {
    status: u16,
    headers: String,
    body: Cow<'static, [u8]>,
}

impl Reply {
    fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            headers: "content-type: application/json; charset=utf-8\r\n\
                      cache-control: no-store\r\n"
                .into(),
            body: body.to_string().into_bytes().into(),
        }
    }

    fn error(status: u16, message: impl Into<String>) -> Self {
        Self::json(status, json!({ "error": message.into() }))
    }

    /// Um arquivo do visualizador, com os cabeçalhos que a Cloudflare usaria.
    fn file(kind: &str, body: impl Into<Cow<'static, [u8]>>) -> Self {
        let cache = if kind.starts_with("text/html") {
            "no-cache"
        } else {
            "public, max-age=300"
        };
        let mut headers = format!("content-type: {kind}\r\ncache-control: {cache}\r\n");
        for line in HEADERS.lines().filter(|line| line.starts_with("  ")) {
            headers += &format!("{}\r\n", line.trim());
        }
        Self {
            status: 200,
            headers,
            body: body.into(),
        }
    }

    async fn send(self, socket: &mut TcpStream) -> std::io::Result<()> {
        let head = format!(
            "HTTP/1.1 {} \r\n{}content-length: {}\r\nconnection: close\r\n\r\n",
            self.status,
            self.headers,
            self.body.len()
        );
        socket.write_all(head.as_bytes()).await?;
        socket.write_all(&self.body).await?;
        socket.shutdown().await
    }
}

/// A página, com a biblioteca do LiveKit vinda daqui e não da internet.
fn index() -> String {
    let local = || {
        let (before, rest) = INDEX.split_once("https://cdn.jsdelivr.net/")?;
        let (_, after) = rest.split_once("/dist/")?;
        Some(format!("{before}/{after}"))
    };
    local().unwrap_or_else(|| INDEX.into())
}

// ---------------------------------------------------------------- tokens

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Ask {
    room: String,
    identity: String,
    name: Option<String>,
    access_code: Option<String>,
    role: String,
}

impl Default for Ask {
    fn default() -> Self {
        Self {
            room: String::new(),
            identity: String::new(),
            name: None,
            access_code: None,
            role: "participant".into(),
        }
    }
}

fn signature(secret: &str, content: &str) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC aceita qualquer tamanho");
    mac.update(content.as_bytes());
    BASE64.encode(mac.finalize().into_bytes())
}

fn sign(secret: &str, claims: &Value) -> String {
    let part = |value: &Value| BASE64.encode(value.to_string());
    let header = part(&json!({ "alg": "HS256", "typ": "JWT" }));
    let content = format!("{header}.{}", part(claims));
    let signature = signature(secret, &content);
    format!("{content}.{signature}")
}

/// Fácil de ditar e de digitar: sem letras que se confundem com números.
fn new_code() -> String {
    const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let code = rand::random::<[u8; 8]>().map(|byte| LETTERS[usize::from(byte % 32)] as char);
    let (left, right) = code.split_at(4);
    format!("{}-{}", String::from_iter(left), String::from_iter(right))
}

// -------------------------------------------------------------- servidor

type Library = Box<dyn Fn() -> Option<Vec<u8>> + Send + Sync>;

struct Server {
    port: u16,
    code: String,
    secret: String,
    program: PathBuf,
    library: Library,
    /// O LiveKit e as redes que existiam quando ele ligou.
    livekit: tokio::sync::Mutex<Option<(LiveKit, Vec<Network>)>>,
    guests: AtomicUsize,
    used: Mutex<Instant>,
    visits: Mutex<HashMap<IpAddr, Vec<Instant>>>,
}

/// Uma conexão com a sala; enquanto houver alguma, o LiveKit não descansa.
struct Guest<'a>(&'a Server);

impl<'a> Guest<'a> {
    fn new(server: &'a Server) -> Self {
        server.guests.fetch_add(1, Ordering::SeqCst);
        Self(server)
    }
}

impl Drop for Guest<'_> {
    fn drop(&mut self) {
        *self.0.used.lock().unwrap() = Instant::now();
        self.0.guests.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Server {
    fn new(port: u16, code: String, program: PathBuf, library: Library) -> Self {
        Self {
            port,
            code,
            secret: BASE64.encode(rand::random::<[u8; 32]>()),
            program,
            library,
            livekit: Default::default(),
            guests: AtomicUsize::new(0),
            used: Mutex::new(Instant::now()),
            visits: Default::default(),
        }
    }

    /// Porta do LiveKit, ligando-o se for preciso. Ele só enxerga as redes que
    /// existiam ao ligar; se elas mudaram e a sala está vazia, começa de novo.
    async fn livekit(&self) -> Result<u16, String> {
        let mut livekit = self.livekit.lock().await;
        *self.used.lock().unwrap() = Instant::now();
        let (networks, ignored) = networks();
        if let Some((running, seen)) = &*livekit {
            let busy = self.guests.load(Ordering::SeqCst) > 0;
            if running.is_running() && (busy || *seen == networks) {
                return Ok(running.port);
            }
        }
        // O antigo sai antes: os dois usam a mesma porta de vídeo.
        *livekit = None;
        let started = LiveKit::start(&self.program, &self.secret, &ignored).await?;
        let port = started.port;
        *livekit = Some((started, networks));
        Ok(port)
    }

    async fn rest(&self) {
        let mut livekit = self.livekit.lock().await;
        let idle = self.used.lock().unwrap().elapsed() > REST_AFTER;
        if idle && self.guests.load(Ordering::SeqCst) == 0 {
            *livekit = None;
        }
    }

    async fn accept(self: Arc<Self>, listener: TcpListener) {
        let places = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
        loop {
            match timeout(MINUTE / 2, listener.accept()).await {
                Ok(Ok((socket, peer))) => {
                    if let Ok(place) = places.clone().try_acquire_owned() {
                        let server = self.clone();
                        tokio::spawn(async move {
                            let _place = place;
                            server.serve(socket, peer.ip()).await;
                        });
                    }
                }
                Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(200)).await,
                Err(_) => {}
            }
            self.rest().await;
        }
    }

    /// Um pedido por conexão.
    async fn serve(&self, mut socket: TcpStream, peer: IpAddr) {
        let _ = socket.set_nodelay(true);
        let mut buffer = Vec::with_capacity(8192);
        let request = timeout(PATIENCE, Request::read(&mut socket, &mut buffer)).await;
        let Ok(Some(request)) = request else { return };
        let reply = if request.path == "/rtc" || request.path.starts_with("/rtc/") {
            match self.tunnel(&mut socket, &request, &buffer).await {
                Ok(()) => return,
                Err(error) => Reply::error(502, error),
            }
        } else if request.method == "POST" && request.path == "/token" {
            let asked = self.token(&mut socket, &request, &mut buffer, peer);
            asked.await.unwrap_or_else(|refused| refused)
        } else {
            self.page(&request)
        };
        let _ = timeout(PATIENCE, reply.send(&mut socket)).await;
    }

    fn page(&self, request: &Request) -> Reply {
        let missing = || Reply::error(404, "Não encontrado.");
        if request.method != "GET" {
            return missing();
        }
        match request.path.as_str() {
            "/health" => Reply::json(200, json!({ "ok": true })),
            "/" => Reply::file("text/html; charset=utf-8", index().into_bytes()),
            LIBRARY => (self.library)().map_or_else(missing, |library| {
                Reply::file("text/javascript; charset=utf-8", library)
            }),
            path => FILES
                .iter()
                .find(|(name, ..)| *name == path)
                .map_or_else(missing, |(_, kind, body)| Reply::file(kind, *body)),
        }
    }

    /// Liga quem pediu ao LiveKit e só volta quando a conversa acaba.
    async fn tunnel(
        &self,
        socket: &mut TcpStream,
        request: &Request,
        buffer: &[u8],
    ) -> Result<(), String> {
        let _guest = Guest::new(self);
        let port = self.livekit().await?;
        let mut livekit = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .map_err(|error| format!("O LiveKit não respondeu. {error}"))?;
        let _ = livekit.set_nodelay(true);
        let sent = if request.websocket {
            livekit.write_all(buffer).await
        } else {
            livekit.write_all(&once(&buffer[..request.end])).await
        };
        if sent.is_ok() {
            let _ = tokio::io::copy_bidirectional(socket, &mut livekit).await;
        }
        Ok(())
    }

    fn limited(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut visits = self.visits.lock().unwrap();
        visits.retain(|_, times| {
            times.retain(|at| now - *at < MINUTE);
            !times.is_empty()
        });
        let recent = visits.entry(ip).or_default();
        let limited = recent.len() >= TOKENS_PER_MINUTE;
        if !limited {
            recent.push(now);
        }
        limited
    }

    async fn token(
        &self,
        socket: &mut TcpStream,
        request: &Request,
        buffer: &mut Vec<u8>,
        peer: IpAddr,
    ) -> Result<Reply, Reply> {
        if self.limited(peer) {
            return Err(Reply::error(429, "Muitas tentativas. Espere um minuto."));
        }
        if request.length > MAX_BODY {
            return Err(Reply::error(413, "Pedido grande demais."));
        }
        let invalid = || Reply::error(400, "JSON inválido.");
        let end = request.end + request.length;
        while buffer.len() < end {
            match timeout(PATIENCE, socket.read_buf(buffer)).await {
                Ok(Ok(read)) if read > 0 => {}
                _ => return Err(invalid()),
            }
        }
        let ask = serde_json::from_slice(&buffer[request.end..end]).map_err(|_| invalid())?;
        let token = self.grant(ask)?;
        // Já deixa a sala pronta: quem recebe o token entra em seguida.
        self.livekit()
            .await
            .map_err(|error| Reply::error(503, error))?;
        let host = request.host.clone();
        let host = host.unwrap_or_else(|| format!("{}:{}", Ipv4Addr::LOCALHOST, self.port));
        Ok(Reply::json(
            200,
            json!({ "token": token, "url": format!("ws://{host}") }),
        ))
    }

    fn grant(&self, ask: Ask) -> Result<String, Reply> {
        // Compara os resumos, para o tempo não revelar o código.
        let digest = |code: &str| Sha256::digest(code.as_bytes());
        if digest(ask.access_code.as_deref().unwrap_or("")) != digest(&self.code) {
            return Err(Reply::error(401, "Código de acesso incorreto."));
        }
        let refuse = |message: &str| Err(Reply::error(400, message));
        let size = |text: &str| text.chars().count();
        if !["participant", "viewer"].contains(&&*ask.role) {
            return refuse("Tipo de participante inválido.");
        }
        if !crate::valid_room(&ask.room) {
            return refuse("Nome de sala inválido.");
        }
        if !(1..=64).contains(&size(&ask.identity)) {
            return refuse("Identidade inválida.");
        }
        let name = ask.name.filter(|name| !name.is_empty());
        if name.as_deref().is_some_and(|name| size(name) > 40) {
            return refuse("Nome inválido.");
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        Ok(sign(
            &self.secret,
            &json!({
                "iss": KEY,
                "sub": ask.identity,
                "name": name.as_deref().unwrap_or(&ask.identity),
                "nbf": now,
                "exp": now + TOKEN_SECONDS,
                "video": {
                    "roomJoin": true,
                    "room": ask.room,
                    "canPublish": ask.role != "viewer",
                    "canPublishData": true,
                    "canSubscribe": true,
                },
            }),
        ))
    }
}

// -------------------------------------------------------------- comandos

struct Running {
    server: Arc<Server>,
    accept: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
pub struct LocalServer {
    running: tokio::sync::Mutex<Option<Running>>,
    /// Quantas vezes a opção foi desligada; é o que interrompe um download.
    stops: AtomicU32,
}

#[derive(Serialize)]
struct Place {
    label: &'static str,
    ip: Ipv4Addr,
    url: String,
}

/// O que a página mostra e usa para entrar e convidar.
#[derive(Serialize)]
pub struct Info {
    url: String,
    code: String,
    networks: Vec<Place>,
    /// Falso no Windows enquanto o firewall não deixa ninguém entrar.
    firewall: bool,
}

/// Com `ask`, pede a permissão de administrador se faltar alguma regra.
#[cfg(windows)]
async fn firewall(directory: PathBuf, ask: bool) -> bool {
    use super::firewall::{allow, allowed};
    let program = livekit::path(&directory);
    tokio::task::spawn_blocking(move || {
        let Ok(app) = std::env::current_exe() else {
            return false;
        };
        allowed(&app, &program) || (ask && allow(&app, &program))
    })
    .await
    .unwrap_or(false)
}

#[cfg(not(windows))]
async fn firewall(_: PathBuf, _: bool) -> bool {
    true
}

async fn listen() -> Result<(TcpListener, u16), String> {
    for port in PORTS {
        if let Ok(listener) = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await {
            return Ok((listener, port));
        }
    }
    Err(format!(
        "As portas {} a {} já estão em uso neste computador.",
        PORTS.start,
        PORTS.end - 1
    ))
}

/// Liga o servidor, ou só devolve os endereços de agora se ele já está ligado.
#[tauri::command]
pub async fn local_server_start<R: Runtime>(
    app: AppHandle<R>,
    local: State<'_, LocalServer>,
    ask: bool,
) -> Result<Info, String> {
    let stops = local.stops.load(Ordering::SeqCst);
    let mut running = local.running.lock().await;
    let paths = app.path();
    let data = paths.app_local_data_dir().map_err(|e| e.to_string())?;
    let mut asked = false;
    if running.is_none() {
        let config = paths.app_config_dir().map_err(|e| e.to_string())?;
        let shown = AtomicU8::new(u8::MAX);
        let program = livekit::install(&data.join("livekit"), |percent| {
            if shown.swap(percent, Ordering::Relaxed) != percent {
                let _ = app.emit("local-server-progress", percent);
            }
            local.stops.load(Ordering::SeqCst) == stops
        })
        .await?;
        let code = match secrets::load_secret(&config, secrets::LOCAL_CODE) {
            Some(code) => code,
            None => {
                let code = new_code();
                secrets::save_secret(&config, secrets::LOCAL_CODE, &code)
                    .map_err(|e| format!("Não foi possível guardar o código de acesso. {e}"))?;
                code
            }
        };
        // Antes de abrir a porta, para o Windows não mostrar o aviso dele.
        firewall(data.join("livekit"), ask).await;
        asked = true;
        let (listener, port) = listen().await?;
        let assets = app.clone();
        let library = move || {
            let resolver = assets.asset_resolver();
            let asset = resolver.get("vendor/livekit-client.umd.js".into())?;
            Some(asset.bytes)
        };
        let server = Arc::new(Server::new(port, code, program, Box::new(library)));
        let accept = tokio::spawn(server.clone().accept(listener));
        *running = Some(Running { server, accept });
    }
    let firewall = firewall(data.join("livekit"), ask && !asked).await;
    let server = &running.as_ref().ok_or("O servidor não iniciou.")?.server;
    let address = |ip: Ipv4Addr| format!("http://{ip}:{}", server.port);
    Ok(Info {
        url: address(Ipv4Addr::LOCALHOST),
        code: server.code.clone(),
        networks: networks()
            .0
            .into_iter()
            .map(|Network { label, ip }| Place {
                label,
                ip,
                url: address(ip),
            })
            .collect(),
        firewall,
    })
}

/// Desliga e esquece o código: da próxima vez, os convites antigos não valem.
#[tauri::command]
pub async fn local_server_stop<R: Runtime>(
    app: AppHandle<R>,
    local: State<'_, LocalServer>,
) -> Result<(), String> {
    local.stops.fetch_add(1, Ordering::SeqCst);
    if let Some(Running { server, accept }) = local.running.lock().await.take() {
        accept.abort();
        // Sem o LiveKit, as conexões abertas terminam sozinhas.
        *server.livekit.lock().await = None;
    }
    let config = app.path().app_config_dir().map_err(|e| e.to_string())?;
    secrets::save_secret(&config, secrets::LOCAL_CODE, "").map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        let library = Box::new(|| Some(b"biblioteca".to_vec()));
        // Sem um LiveKit de verdade, o token para na hora de ligar a sala.
        Server::new(1, "abcd-efgh".into(), "/nao/existe".into(), library)
    }

    fn ask(changes: Value) -> Result<Value, u16> {
        let mut body = json!({ "room": "cinema de sexta", "identity": "gwen-1", "name": "Gwen", "accessCode": "abcd-efgh" });
        for (key, value) in changes.as_object().unwrap() {
            body[key] = value.clone();
        }
        let server = server();
        let token = server
            .grant(serde_json::from_value(body).unwrap())
            .map_err(|reply| reply.status)?;
        let (content, signed) = token.rsplit_once('.').unwrap();
        assert_eq!(signed, signature(&server.secret, content));
        let claims = content.split_once('.').unwrap().1;
        Ok(serde_json::from_slice(&BASE64.decode(claims).unwrap()).unwrap())
    }

    #[test]
    fn tokens_follow_the_rules_of_the_hosted_server() {
        let claims = ask(json!({ "name": "Júlia 🎬", "room": "Sala da Júlia" })).unwrap();
        assert_eq!(claims["name"], "Júlia 🎬");
        assert_eq!(claims["video"]["room"], "Sala da Júlia");
        assert_eq!(claims["video"]["canPublish"], true);
        assert_eq!(
            claims["exp"].as_u64().unwrap() - claims["nbf"].as_u64().unwrap(),
            7200
        );
        let viewer = ask(json!({ "role": "viewer", "name": null })).unwrap();
        assert_eq!(viewer["video"]["canPublish"], false);
        assert_eq!(viewer["name"], "gwen-1");

        for (status, change) in [
            (401, json!({ "accessCode": "errado" })),
            (401, json!({ "accessCode": null })),
            (400, json!({ "room": "../x" })),
            (400, json!({ "room": "a".repeat(65) })),
            (400, json!({ "identity": "" })),
            (400, json!({ "name": "n".repeat(41) })),
            (400, json!({ "role": "admin" })),
        ] {
            assert_eq!(ask(change.clone()).unwrap_err(), status, "{change}");
        }
    }

    #[test]
    fn signature_matches_a_known_token() {
        // O exemplo de jwt.io.
        let content = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ";
        assert_eq!(
            signature("your-256-bit-secret", content),
            "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c"
        );
    }

    #[test]
    fn a_plain_request_to_livekit_closes_the_connection() {
        let head = b"GET /rtc/validate?a=1 HTTP/1.1\r\nHost: x\r\nConnection: keep-alive\r\nOrigin: tauri://localhost\r\n\r\n";
        let sent = String::from_utf8(once(head)).unwrap();
        assert_eq!(
            sent,
            "GET /rtc/validate?a=1 HTTP/1.1\r\nHost: x\r\nOrigin: tauri://localhost\r\nconnection: close\r\n\r\n"
        );
        let request = Request::parse(sent.as_bytes()).unwrap().unwrap();
        assert_eq!(
            (&*request.path, request.websocket),
            ("/rtc/validate", false)
        );
    }

    #[test]
    fn networks_have_names_people_know() {
        assert_eq!(label("wlan0", [192, 168, 0, 12].into()), "Rede local");
        assert_eq!(label("tailscale0", [100, 101, 2, 3].into()), "Tailscale");
        assert_eq!(label("ztabc", [10, 1, 1, 1].into()), "ZeroTier");
        assert_eq!(label("wg0", [10, 1, 1, 1].into()), "VPN");
        assert_eq!(label("minha-vpn", [100, 64, 0, 1].into()), "VPN");
        assert_eq!(label("eth0", [100, 20, 0, 1].into()), "Rede local");
        assert_eq!(label("Tailscale", [10, 1, 1, 1].into()), "Tailscale");
        assert_eq!(label("ZeroTier One [abc]", [10, 1, 1, 1].into()), "ZeroTier");
        assert_eq!(label("Radmin VPN", [26, 1, 1, 1].into()), "VPN");
        assert_eq!(label("Wi-Fi", [192, 168, 0, 2].into()), "Rede local");
    }

    #[tokio::test]
    async fn answers_over_the_network() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(Arc::new(server()).accept(listener));
        let ask = |head: &str, body: &str| {
            let request = format!(
                "{head} HTTP/1.1\r\nhost: teste\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            async move {
                let mut socket = TcpStream::connect(address).await.unwrap();
                socket.write_all(request.as_bytes()).await.unwrap();
                let mut answer = Vec::new();
                let _ = socket.read_to_end(&mut answer).await;
                String::from_utf8_lossy(&answer).into_owned()
            }
        };

        assert!(ask("GET /health", "").await.starts_with("HTTP/1.1 200"));
        let page = ask("GET /?sala=x", "").await;
        assert!(page.contains("content-security-policy: default-src 'self'"));
        assert!(page.contains("src=\"/livekit-client.umd.js\""));
        assert!(!page.contains("https://cdn.jsdelivr.net/npm"));
        assert!(ask("GET /livekit-client.umd.js", "")
            .await
            .ends_with("biblioteca"));
        for (name, ..) in FILES {
            assert!(ask(&format!("GET {name}"), "").await.contains(" 200 "));
        }
        assert!(ask("GET /../Cargo.toml", "").await.contains(" 404 "));
        assert!(ask("DELETE /", "").await.contains(" 404 "));

        assert!(ask("POST /token", "{").await.contains(" 400 "));
        let large = "x".repeat(MAX_BODY + 1);
        assert!(ask("POST /token", &large).await.contains(" 413 "));
        let valid = r#"{"room":"a","identity":"b","accessCode":"abcd-efgh"}"#;
        let answer = ask("POST /token", valid).await;
        assert!(answer.contains(" 503 ") && answer.contains("O LiveKit não iniciou"));
        for _ in 3..TOKENS_PER_MINUTE {
            assert!(ask("POST /token", "{}").await.contains(" 401 "));
        }
        assert!(ask("POST /token", valid).await.contains(" 429 "));
        task.abort();
    }
}
