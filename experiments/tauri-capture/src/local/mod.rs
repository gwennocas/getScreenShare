//! Servidor local: este computador como servidor da sala, no Windows e no Linux.

#[cfg(windows)]
mod firewall;
mod livekit;
pub mod server;

#[cfg(target_os = "linux")]
use crate::linux::desktop as secrets;

/// `GETSCREENSHARE_DEBUG=1` escreve no terminal o que o app está fazendo.
pub fn debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("GETSCREENSHARE_DEBUG").is_some())
}

/// O código do servidor local, cifrado pelo Windows (DPAPI).
#[cfg(windows)]
mod secrets {
    use crate::legacy_settings::{protect, unprotect};
    use std::{fs, io, path::Path};

    pub const LOCAL_CODE: &str = "codigo-do-servidor-local";

    pub fn load_secret(directory: &Path, name: &str) -> Option<String> {
        unprotect(&fs::read(directory.join(name)).ok()?).ok()
    }

    /// Vazio apaga.
    pub fn save_secret(directory: &Path, name: &str, code: &str) -> io::Result<()> {
        let target = directory.join(name);
        if code.is_empty() {
            return match fs::remove_file(target) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        fs::create_dir_all(directory)?;
        fs::write(target, protect(code).map_err(io::Error::other)?)
    }

    #[test]
    fn the_code_survives_and_is_not_stored_in_clear() {
        let folder = tempfile::tempdir().unwrap();
        save_secret(folder.path(), LOCAL_CODE, "abcd-efgh").unwrap();
        assert_ne!(fs::read(folder.path().join(LOCAL_CODE)).unwrap(), b"abcd-efgh");
        assert_eq!(load_secret(folder.path(), LOCAL_CODE).as_deref(), Some("abcd-efgh"));
        save_secret(folder.path(), LOCAL_CODE, "").unwrap();
        assert_eq!(load_secret(folder.path(), LOCAL_CODE), None);
    }
}
