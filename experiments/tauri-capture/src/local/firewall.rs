//! Regras do firewall do Windows para a sala local, criadas com o aviso de administrador.

use crate::updater::quote_powershell;
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};
use std::{
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// O nome leva o caminho do programa: se ele mudar de lugar, a regra é pedida de novo.
fn name(protocol: &str, program: &Path) -> String {
    let path = program.to_string_lossy().to_lowercase();
    let hash = format!("{:x}", Sha256::digest(path.as_bytes()));
    format!("getScreenShare sala {protocol} {}", &hash[..8])
}

/// Já existem as duas regras? Consultar não precisa de administrador.
pub fn allowed(app: &Path, livekit: &Path) -> bool {
    [("TCP", app), ("UDP", livekit)]
        .iter()
        .all(|(protocol, program)| {
            let rule = format!("name={}", name(protocol, program));
            Command::new("netsh")
                .args(["advfirewall", "firewall", "show", "rule", &rule])
                .stdout(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .is_ok_and(|status| status.success())
        })
}

/// Só a rede local e a faixa da Tailscale, nunca a internet toda. Um bloqueio
/// antigo (o aviso do Windows recusado) vence a permissão, por isso sai antes.
fn script(app: &Path, livekit: &Path) -> String {
    let mut script = String::from("$ErrorActionPreference = 'Stop'\n");
    for (protocol, program) in [("TCP", app), ("UDP", livekit)] {
        let path = quote_powershell(program);
        let rule = name(protocol, program);
        script += &format!(
            "Get-NetFirewallApplicationFilter -Program {path} -ErrorAction SilentlyContinue | \
             Get-NetFirewallRule | Where-Object {{ $_.Direction -eq 'Inbound' -and $_.Action -eq 'Block' }} | \
             Remove-NetFirewallRule\n\
             New-NetFirewallRule -DisplayName '{rule}' -Direction Inbound -Action Allow -Protocol {protocol} \
             -Program {path} -RemoteAddress 'LocalSubnet','100.64.0.0/10' -Profile Any | Out-Null\n"
        );
    }
    script
}

/// Abre o aviso de administrador e espera. Volta `false` se a pessoa recusar.
pub fn allow(app: &Path, livekit: &Path) -> bool {
    let utf16: Vec<u8> = script(app, livekit)
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let elevate = format!(
        "Start-Process \"$PSHOME\\powershell.exe\" -Verb RunAs -Wait -WindowStyle Hidden \
         -ArgumentList '-NoProfile -NonInteractive -EncodedCommand {}'",
        STANDARD.encode(utf16)
    );
    let _ = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &elevate])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    allowed(app, livekit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_open_only_to_near_networks_and_quote_the_path() {
        let app = Path::new(r"C:\Users\D'Ávila\app.exe");
        let livekit = Path::new(r"C:\x\livekit.exe");
        let script = script(app, livekit);
        assert_eq!(script.matches("-RemoteAddress 'LocalSubnet','100.64.0.0/10'").count(), 2);
        assert!(script.contains(r"-Program 'C:\Users\D''Ávila\app.exe'"));
        assert_ne!(name("TCP", app), name("TCP", livekit));
        assert!(!allowed(app, livekit));
    }
}
