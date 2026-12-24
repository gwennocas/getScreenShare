//! O LiveKit do servidor local: baixado do projeto oficial na primeira vez e
//! ligado só enquanto há gente usando.

use super::debug;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    net::{Ipv4Addr, TcpListener, UdpSocket},
    ops::Range,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{Arc, Mutex},
    time::Duration,
};

const VERSION: &str = "1.14.1";
/// Pacote oficial para este processador e o SHA-256 publicado com ele.
#[cfg(target_arch = "x86_64")]
const PACKAGE: Option<(&str, &str)> = Some((
    "amd64",
    "29343c0fec9fd0ef87e68fd339eb7aae4b8c9c22217db7b5695bb0290f91eb54",
));
#[cfg(target_arch = "aarch64")]
const PACKAGE: Option<(&str, &str)> = Some((
    "arm64",
    "b1c0e69aee187f43b31bf819abd269458a1d592cea10a6b2e7b839739740d21b",
));
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const PACKAGE: Option<(&str, &str)> = None;

const PROGRAM: &str = "livekit-server";
/// Vídeo e áudio usam uma porta só, para caber em uma regra de firewall.
const MEDIA_PORTS: Range<u16> = 7882..7892;

/// O programa, baixado se ainda não estiver aqui. `progress` recebe a
/// porcentagem e devolve falso para desistir.
pub async fn install(directory: &Path, progress: impl Fn(u8) -> bool) -> Result<PathBuf, String> {
    let program = directory.join(format!("{PROGRAM}-{VERSION}"));
    if !program.is_file() {
        let (arch, sha256) =
            PACKAGE.ok_or("O servidor local não existe para o processador deste computador.")?;
        let url = format!(
            "https://github.com/livekit/livekit/releases/download/v{VERSION}/\
             livekit_{VERSION}_linux_{arch}.tar.gz"
        );
        download(&url, sha256, &program, progress).await?;
    }
    Ok(program)
}

async fn download(
    url: &str,
    sha256: &str,
    program: &Path,
    progress: impl Fn(u8) -> bool,
) -> Result<(), String> {
    let lost = |_: reqwest::Error| {
        "Não foi possível baixar o LiveKit. Confira a internet e tente de novo.".to_string()
    };
    let disk = |error: io::Error| format!("Não foi possível guardar o LiveKit. {error}");

    let directory = program.parent().ok_or("Pasta inválida.")?;
    fs::create_dir_all(directory).map_err(disk)?;
    // Some sozinha no fim, inclusive se algo falhar no meio.
    let work = tempfile::tempdir_in(directory).map_err(disk)?;
    let package = work.path().join("pacote.tar.gz");
    let mut file = fs::File::create(&package).map_err(disk)?;

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(20))
        .build()
        .map_err(lost)?;
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(lost)?;
    let total = response.content_length().unwrap_or(0);
    let (mut received, mut hash) = (0, Sha256::new());
    while let Some(chunk) = response.chunk().await.map_err(lost)? {
        hash.update(&chunk);
        file.write_all(&chunk).map_err(disk)?;
        received += chunk.len() as u64;
        let percent = (received * 100).checked_div(total).unwrap_or(0).min(100);
        if !progress(percent as u8) {
            return Err("O download foi cancelado.".into());
        }
    }
    drop(file);
    if format!("{:x}", hash.finalize()) != sha256 {
        return Err("O LiveKit baixado não é o esperado e foi descartado. Tente de novo.".into());
    }

    let mut unpack = Command::new("tar");
    unpack.arg("-xzf").arg(&package).arg("-C").arg(work.path());
    let unpacked = tokio::task::spawn_blocking(move || unpack.arg(PROGRAM).output())
        .await
        .map_err(io::Error::other)
        .and_then(|output| output)
        .map_err(disk)?;
    if !unpacked.status.success() {
        return Err(format!(
            "Não foi possível abrir o pacote do LiveKit. {}",
            String::from_utf8_lossy(&unpacked.stderr).trim()
        ));
    }
    fs::rename(work.path().join(PROGRAM), program).map_err(disk)
}

/// Um LiveKit rodando. Soltar este valor encerra o processo.
pub struct LiveKit {
    child: Arc<Mutex<Child>>,
    /// Porta da sinalização, que só este computador alcança.
    pub port: u16,
}

impl LiveKit {
    /// Volta quando ele já aceita conexões. `ignored` são interfaces de rede
    /// que não levam a outra pessoa, como as de contêineres.
    pub async fn start(program: &Path, secret: &str, ignored: &[String]) -> Result<Self, String> {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .map_err(|error| format!("Não há porta livre para o servidor. {error}"))?
            .port();
        let media = MEDIA_PORTS
            .into_iter()
            .find(|port| UdpSocket::bind((Ipv4Addr::UNSPECIFIED, *port)).is_ok())
            .ok_or("As portas de vídeo do servidor local estão ocupadas.")?;
        let config = serde_json::json!({
            "port": port,
            "bind_addresses": [Ipv4Addr::LOCALHOST],
            "keys": { super::server::KEY: secret },
            "rtc": {
                "udp_port": media,
                "tcp_port": 0,
                "use_external_ip": false,
                // Sem rede nenhuma, a sala ainda funciona neste computador.
                "enable_loopback_candidate": true,
                "interfaces": { "excludes": ignored },
            },
            "logging": { "level": if debug() { "info" } else { "error" } },
        });
        let mut command = Command::new(program);
        // Só o próprio usuário lê o ambiente de um processo; os argumentos, todos.
        command
            .env_clear()
            .env("LIVEKIT_CONFIG", config.to_string());

        let failed = |error: String| format!("O LiveKit não iniciou. {error}");
        let (sender, started) = tokio::sync::oneshot::channel();
        let last = Arc::new(Mutex::new(String::new()));
        let output = last.clone();
        std::thread::Builder::new()
            .name("livekit".into())
            .spawn(move || supervise(command, sender, &output))
            .map_err(|error| failed(error.to_string()))?;
        let child = started
            .await
            .map_err(|error| failed(error.to_string()))?
            .map_err(|error| failed(error.to_string()))?;
        let this = Self { child, port };
        for _ in 0..400 {
            let address = (Ipv4Addr::LOCALHOST, port);
            if tokio::net::TcpStream::connect(address).await.is_ok() {
                return Ok(this);
            }
            if !this.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let reason = last.lock().unwrap().clone();
        Err(failed(reason))
    }

    pub fn is_running(&self) -> bool {
        matches!(self.child.lock().unwrap().try_wait(), Ok(None))
    }
}

impl Drop for LiveKit {
    fn drop(&mut self) {
        // Não há o que salvar. Esperar garante que a porta de vídeo ficou livre.
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

type Started = tokio::sync::oneshot::Sender<io::Result<Arc<Mutex<Child>>>>;

/// Cria o processo e acompanha o que ele escreve até o fim. O pedido para ele
/// cair junto com o app vale enquanto existir a thread que o criou: esta.
fn supervise(mut command: Command, started: Started, last: &Mutex<String>) {
    let app = std::process::id();
    let spawn = || {
        let (reader, writer) = io::pipe()?;
        command.stdout(writer.try_clone()?).stderr(writer);
        unsafe {
            command.pre_exec(move || {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                if libc::getppid() as u32 != app {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                Ok(())
            })
        };
        let child = command.spawn()?;
        // Solta a ponta de escrita; assim a leitura termina com o processo.
        drop(command);
        Ok((reader, Arc::new(Mutex::new(child))))
    };
    let (reader, child) = match spawn() {
        Ok(running) => running,
        Err(error) => {
            let _ = started.send(Err(error));
            return;
        }
    };
    let _ = started.send(Ok(child.clone()));
    for line in BufReader::new(reader).lines().map_while(Result::ok) {
        if debug() {
            eprintln!("[livekit] {line}");
        }
        *last.lock().unwrap() = line;
    }
    let _ = child.lock().unwrap().wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU8, Ordering};

    fn script(path: &Path, body: &str) {
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }

    /// Um pacote como o oficial, servido por HTTP para um único pedido.
    fn publish(directory: &Path) -> (String, String) {
        script(&directory.join(PROGRAM), "exit 3");
        fs::write(directory.join("LICENSE"), "texto").unwrap();
        let package = directory.join("pacote.tar.gz");
        let packed = Command::new("tar")
            .arg("-czf")
            .arg(&package)
            .arg("-C")
            .arg(directory)
            .args(["LICENSE", PROGRAM])
            .status()
            .unwrap();
        assert!(packed.success());
        let body = fs::read(&package).unwrap();
        let sha256 = format!("{:x}", Sha256::digest(&body));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://{}/pacote", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = io::Read::read(&mut socket, &mut [0; 1024]);
            let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
            let _ = socket.write_all(&[head.as_bytes(), &body].concat());
        });
        (url, sha256)
    }

    fn names(directory: &Path) -> Vec<String> {
        fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[tokio::test]
    async fn installs_only_the_expected_package() {
        let origin = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let program = target.path().join("servidor/livekit");
        let folder = target.path().join("servidor");

        let (url, _) = publish(origin.path());
        let error = download(&url, &"0".repeat(64), &program, |_| true).await;
        assert!(error.unwrap_err().contains("não é o esperado"));
        assert!(names(&folder).is_empty());

        let (url, sha256) = publish(origin.path());
        let error = download(&url, &sha256, &program, |_| false).await;
        assert!(error.unwrap_err().contains("cancelado"));
        assert!(names(&folder).is_empty());

        let (url, sha256) = publish(origin.path());
        let percent = AtomicU8::new(0);
        download(&url, &sha256, &program, |p| {
            percent.store(p, Ordering::Relaxed);
            true
        })
        .await
        .unwrap();
        assert_eq!(percent.into_inner(), 100);
        assert_eq!(names(&folder), ["livekit"]);
        // Veio com permissão de execução; este só sai com o código 3.
        assert_eq!(Command::new(&program).status().unwrap().code(), Some(3));
    }

    #[tokio::test]
    async fn a_server_that_dies_tells_why() {
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("livekit");
        script(&program, "echo 'porta ocupada'; exit 1");
        let error = LiveKit::start(&program, "segredo", &[])
            .await
            .err()
            .unwrap();
        assert_eq!(error, "O LiveKit não iniciou. porta ocupada");
    }
}
