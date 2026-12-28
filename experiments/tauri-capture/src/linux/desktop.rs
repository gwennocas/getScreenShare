//! Diferenças entre as áreas de trabalho: bandeja e código de acesso.

use ashpd::zbus;
use gtk::prelude::CssProviderExt;
use std::{
    fs, io,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    time::Duration,
};

/// A biblioteca da bandeja é carregada em tempo de execução. Sem ela, criar o
/// ícone derrubaria o app.
pub fn tray_library() -> bool {
    [c"libayatana-appindicator3.so.1", c"libappindicator3.so.1"]
        .iter()
        .any(|name| !unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_LAZY) }.is_null())
}

/// O GNOME sem extensão não mostra bandeja. Ali, fechar a janela precisa
/// encerrar o app em vez de escondê-lo sem ter como voltar.
pub fn tray_visible() -> bool {
    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    let query = async {
        let bus = zbus::Connection::session().await.ok()?;
        let reply = bus
            .call_method(
                Some(WATCHER),
                "/StatusNotifierWatcher",
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(WATCHER, "IsStatusNotifierHostRegistered"),
            )
            .await
            .ok()?;
        let value: zbus::OwnedVariant = reply.body().deserialize().ok()?;
        bool::try_from(value).ok()
    };
    tauri::async_runtime::block_on(async {
        tokio::time::timeout(Duration::from_millis(400), query).await
    })
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// Listas de opções, menus de contexto e dicas são janelas do GTK e não enxergam
/// o CSS da página. Roda na thread principal.
pub fn style_menus(style: &crate::WindowStyle) {
    thread_local! {
        static MENUS: gtk::CssProvider = {
            let provider = gtk::CssProvider::new();
            if let Some(screen) = gtk::gdk::Screen::default() {
                gtk::StyleContext::add_provider_for_screen(
                    &screen,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
            }
            provider
        };
    }
    let rgb = |color: &tauri::window::Color| format!("rgb({},{},{})", color.0, color.1, color.2);
    let (surface, raised, line) = (rgb(&style.surface), rgb(&style.raised), rgb(&style.line));
    let (text, accent, on_accent) = (rgb(&style.text), rgb(&style.accent), rgb(&style.on_accent));
    let css = format!(
        "treeview.view, menu, .menu, tooltip.background {{
            background-color: {surface}; background-image: none; color: {text};
            -GtkTreeView-vertical-separator: 10;
        }}
        scrolledwindow.frame, menu, .menu, tooltip.background {{
            border: 1px solid {line}; border-radius: 0;
        }}
        menu menuitem, tooltip label {{ color: {text}; }}
        menu menuitem:disabled {{ color: alpha({text}, .5); }}
        menu menuitem:hover {{ background-color: {raised}; }}
        treeview.view:hover, treeview.view:selected {{
            background-color: {accent}; color: {on_accent};
        }}"
    );
    MENUS.with(|provider| {
        if let Err(error) = provider.load_from_data(css.as_bytes()) {
            eprintln!("Não foi possível colorir os menus: {error}");
        }
    });
}

pub const ACCESS_CODE: &str = "codigo-de-acesso";
/// O código que este computador exige quando é ele o servidor.
pub const LOCAL_CODE: &str = "codigo-do-servidor-local";

/// No Windows o sistema cifra o código. No Linux não há um cofre presente em
/// toda instalação, então ele fica em um arquivo que só o dono consegue ler.
pub fn load_secret(directory: &Path, name: &str) -> Option<String> {
    fs::read_to_string(directory.join(name)).ok()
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
    if load_secret(directory, name).as_deref() == Some(code) {
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    // Escreve ao lado e troca: uma queda no meio não deixa meio código.
    let draft = directory.join(format!(".{name}.novo"));
    let _ = fs::remove_file(&draft);
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&draft)
        .and_then(|mut file| file.write_all(code.as_bytes()))
        .and_then(|_| fs::rename(&draft, target));
    if written.is_err() {
        let _ = fs::remove_file(&draft);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn codigo_de_acesso_so_para_o_dono() {
        let directory =
            std::env::temp_dir().join(format!("getscreenshare-teste-{}", std::process::id()));
        assert_eq!(load_secret(&directory, ACCESS_CODE), None);
        save_secret(&directory, ACCESS_CODE, "").unwrap();
        save_secret(&directory, ACCESS_CODE, "segredo ç").unwrap();
        save_secret(&directory, ACCESS_CODE, "outro").unwrap();
        assert_eq!(
            load_secret(&directory, ACCESS_CODE).as_deref(),
            Some("outro")
        );
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&directory.join(ACCESS_CODE)), 0o600);
        assert_eq!(mode(&directory), 0o700);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
        save_secret(&directory, ACCESS_CODE, "").unwrap();
        assert_eq!(load_secret(&directory, ACCESS_CODE), None);
        fs::remove_dir(&directory).unwrap();
    }
}
