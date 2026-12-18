//! Estado de mídia de cada pessoa (o que ela está enviando) e qualidade da conexão.

use serde::{Deserialize, Serialize};

/// Predefinições de qualidade da tela, as mesmas do app atual.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoQuality {
    /// Resolução da fonte a 60 fps (~12 Mbps).
    Source60,
    /// 1080p a 60 fps (~6 Mbps). Padrão.
    #[default]
    #[serde(rename = "1080p60")]
    P1080_60,
    /// 1080p a 30 fps (~4 Mbps).
    #[serde(rename = "1080p30")]
    P1080_30,
    /// 720p a 60 fps (~3,5 Mbps).
    #[serde(rename = "720p60")]
    P720_60,
    /// 720p a 30 fps (~2 Mbps).
    #[serde(rename = "720p30")]
    P720_30,
}

impl VideoQuality {
    pub const ALL: [Self; 5] = [
        Self::Source60,
        Self::P1080_60,
        Self::P1080_30,
        Self::P720_60,
        Self::P720_30,
    ];

    /// Altura máxima em pixels (`None` = resolução da fonte).
    pub fn max_height(self) -> Option<u32> {
        match self {
            Self::Source60 => None,
            Self::P1080_60 | Self::P1080_30 => Some(1080),
            Self::P720_60 | Self::P720_30 => Some(720),
        }
    }

    pub fn fps(self) -> u32 {
        match self {
            Self::P1080_30 | Self::P720_30 => 30,
            _ => 60,
        }
    }

    /// Bitrate alvo em kbps.
    pub fn bitrate_kbps(self) -> u32 {
        match self {
            Self::Source60 => 12_000,
            Self::P1080_60 => 6_000,
            Self::P1080_30 => 4_000,
            Self::P720_60 => 3_500,
            Self::P720_30 => 2_000,
        }
    }

    /// Rótulo da UI.
    pub fn label_pt(self) -> &'static str {
        match self {
            Self::Source60 => "Fonte, 60 fps",
            Self::P1080_60 => "1080p, 60 fps",
            Self::P1080_30 => "1080p, 30 fps",
            Self::P720_60 => "720p, 60 fps",
            Self::P720_30 => "720p, 30 fps",
        }
    }
}

/// Tipo de conteúdo da tela: decide se a queda de qualidade sacrifica nitidez ou fluidez.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentHint {
    /// "Jogo/vídeo (fluidez)": mantém o fps, cai a resolução.
    #[default]
    Motion,
    /// "Código/texto (nitidez)": mantém a resolução, cai o fps.
    Detail,
}

/// Tela sendo compartilhada.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScreenShare {
    pub quality: VideoQuality,
    #[serde(default)]
    pub content: ContentHint,
    /// Inclui o áudio do computador.
    #[serde(default)]
    pub audio: bool,
}

/// O que uma pessoa está enviando agora. Vazio = só assistindo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MediaState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<ScreenShare>,
    #[serde(default)]
    pub camera: bool,
}

impl MediaState {
    pub fn is_sharing(&self) -> bool {
        self.screen.is_some() || self.camera
    }
}

/// Qualidade da conexão que a pessoa vê (o indicador da barra superior).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionQuality {
    #[default]
    Unknown,
    Excellent,
    Good,
    Poor,
    Reconnecting,
}

impl ConnectionQuality {
    pub fn label_pt(self) -> &'static str {
        match self {
            Self::Unknown => "Conectando",
            Self::Excellent => "Excelente",
            Self::Good => "Boa",
            Self::Poor => "Ruim",
            Self::Reconnecting => "Reconectando",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_wire_names() {
        let names: Vec<String> = VideoQuality::ALL
            .iter()
            .map(|q| serde_json::to_string(q).unwrap())
            .collect();
        assert_eq!(
            names,
            [
                r#""source60""#,
                r#""1080p60""#,
                r#""1080p30""#,
                r#""720p60""#,
                r#""720p30""#
            ]
        );
        assert_eq!(VideoQuality::default(), VideoQuality::P1080_60);
        assert_eq!(VideoQuality::P720_30.fps(), 30);
        assert_eq!(VideoQuality::Source60.max_height(), None);
    }

    #[test]
    fn media_state_defaults() {
        let m: MediaState = serde_json::from_str("{}").unwrap();
        assert!(!m.is_sharing());
        let m: MediaState =
            serde_json::from_str(r#"{"screen":{"quality":"720p60"},"camera":true}"#).unwrap();
        assert_eq!(m.screen.unwrap().content, ContentHint::Motion);
        assert!(m.is_sharing());
        assert_eq!(
            serde_json::to_string(&MediaState::default()).unwrap(),
            r#"{"camera":false}"#
        );
    }
}
