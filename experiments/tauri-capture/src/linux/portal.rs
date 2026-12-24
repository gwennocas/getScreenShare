//! Escolha da tela pelo portal do sistema (xdg-desktop-portal), que funciona no
//! Wayland e nos desktops X11 que o implementam.

use super::MediaError;
use ashpd::desktop::{
    screencast::{
        CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType,
    },
    PersistMode, ResponseError, Session,
};
use std::os::fd::OwnedFd;

/// Uma transmissão autorizada pelo usuário. Fechar encerra a captura no sistema.
pub struct Portal {
    proxy: Screencast,
    session: Session<Screencast>,
    pub node: u32,
    pub size: Option<(u32, u32)>,
    pub window: bool,
}

impl Portal {
    /// Abre o seletor do sistema e espera a pessoa escolher.
    pub async fn open() -> Result<Self, MediaError> {
        let proxy = Screencast::new().await.map_err(portal_error)?;
        let kinds = proxy.available_source_types().await.map_err(portal_error)?;
        let sources = kinds & (SourceType::MONITOR | SourceType::WINDOW);
        let cursors = proxy.available_cursor_modes().await.unwrap_or_default();
        let mut options = SelectSourcesOptions::default()
            .set_multiple(false)
            .set_persist_mode(PersistMode::DoNot);
        if !sources.is_empty() {
            options = options.set_sources(sources);
        }
        if cursors.contains(CursorMode::EMBEDDED) {
            options = options.set_cursor_mode(CursorMode::EMBEDDED);
        }

        let session = proxy
            .create_session(Default::default())
            .await
            .map_err(portal_error)?;
        let picked = async {
            proxy.select_sources(&session, options).await?.response()?;
            proxy
                .start(&session, None, Default::default())
                .await?
                .response()
        }
        .await;
        let streams = match picked {
            Ok(streams) => streams,
            Err(error) => {
                let _ = session.close().await;
                return Err(portal_error(error));
            }
        };
        let Some(stream) = streams.streams().first() else {
            let _ = session.close().await;
            return Err(MediaError::not_found(
                "O sistema não devolveu nenhuma tela.",
            ));
        };
        Ok(Self {
            node: stream.pipe_wire_node_id(),
            size: stream
                .size()
                .filter(|(w, h)| *w > 0 && *h > 0)
                .map(|(w, h)| (w as u32, h as u32)),
            window: stream.source_type() == Some(SourceType::WINDOW),
            proxy,
            session,
        })
    }

    /// Uma conexão nova com o PipeWire, restrita a esta tela. Cada captura
    /// precisa da sua: a conexão não pode ser reaproveitada depois de fechada.
    pub async fn remote(&self) -> Result<OwnedFd, MediaError> {
        self.proxy
            .open_pipe_wire_remote(&self.session, OpenPipeWireRemoteOptions::default())
            .await
            .map_err(portal_error)
    }

    /// Espera o sistema encerrar a sessão (por exemplo, "Parar de compartilhar"
    /// no painel do desktop).
    pub async fn closed(&self) {
        use futures_util::StreamExt;
        match self.session.receive_closed().await {
            Ok(mut closed) => {
                closed.next().await;
            }
            // Sem o sinal, o fim é percebido pela própria captura.
            Err(_) => std::future::pending().await,
        }
    }

    pub async fn close(&self) {
        let _ = self.session.close().await;
    }
}

fn portal_error(error: ashpd::Error) -> MediaError {
    use ashpd::Error;
    match error {
        Error::Response(ResponseError::Cancelled) => {
            MediaError::cancelled("A escolha da tela foi cancelada.")
        }
        Error::PortalNotFound(_) => MediaError::not_supported(
            "Seu desktop não tem um portal de captura de tela. Instale o pacote dele: \
             xdg-desktop-portal-gnome, -kde, -wlr ou -hyprland.",
        ),
        Error::Zbus(error) => MediaError::not_supported(format!(
            "Não foi possível falar com o portal do sistema (xdg-desktop-portal). {error}"
        )),
        error => MediaError::failed(format!("O portal do sistema recusou a captura. {error}")),
    }
}
