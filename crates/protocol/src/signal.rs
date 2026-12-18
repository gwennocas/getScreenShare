//! Sinalização WebRTC entre dois pares, repassada pelo servidor sem ler o conteúdo.
//!
//! Os campos seguem o formato do navegador (`RTCSessionDescriptionInit` e
//! `RTCIceCandidateInit`) e o serde do webrtc-rs, então o viewer do celular e o app
//! nativo trocam o mesmo JSON sem conversão.
//!
//! Perfect negotiation: cada par sabe se é "educado" com [`is_polite`] (decidido pelos
//! ids, sem mensagem extra). O par educado desfaz a própria oferta quando há colisão;
//! o outro ignora a oferta que chegou. [`Negotiation`] guarda esse estado e diz o que
//! fazer com cada descrição recebida.

use serde::{Deserialize, Serialize};

use crate::PeerId;

/// Tipo da descrição de sessão, como no navegador.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SdpType {
    Offer,
    Answer,
    Pranswer,
    Rollback,
}

/// Descrição de sessão: `{"type":"offer","sdp":"v=0..."}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDescription {
    #[serde(rename = "type")]
    pub kind: SdpType,
    #[serde(default)]
    pub sdp: String,
}

/// Candidato ICE (`RTCIceCandidateInit`). `candidate` vazio = fim dos candidatos.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IceCandidate {
    pub candidate: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdp_mid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdp_m_line_index: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username_fragment: Option<String>,
}

/// O que vai dentro de um `signal`. No fio: `{"kind":"description",...}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SignalPayload {
    /// Oferta ou resposta. `session` cresce a cada nova PeerConnection com o mesmo par
    /// (reconexão), para descartar mensagens velhas.
    Description {
        description: SessionDescription,
        #[serde(default)]
        session: u32,
    },
    /// Um candidato ICE (trickle).
    Candidate {
        candidate: IceCandidate,
        #[serde(default)]
        session: u32,
    },
    /// Pede ao outro par que reinicie o ICE (ele manda uma nova oferta com ice restart).
    RestartIce {
        #[serde(default)]
        session: u32,
    },
    /// Este par desistiu da conexão (sair da sala ou trocar de sessão).
    Bye {
        #[serde(default)]
        session: u32,
    },
}

impl SignalPayload {
    pub fn session(&self) -> u32 {
        match self {
            Self::Description { session, .. }
            | Self::Candidate { session, .. }
            | Self::RestartIce { session }
            | Self::Bye { session } => *session,
        }
    }
}

/// Quem é o par "educado" na perfect negotiation: o de id menor. Os dois lados
/// chegam à mesma resposta sem conversar.
pub fn is_polite(me: &PeerId, other: &PeerId) -> bool {
    me.as_str() < other.as_str()
}

/// O que fazer com uma descrição recebida.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnDescription {
    /// Aplicar como remota (e responder se for oferta).
    Apply,
    /// Colisão e eu sou educado: fazer rollback da minha oferta e então aplicar.
    RollbackThenApply,
    /// Colisão e eu não sou educado: ignorar esta oferta (e candidatos dela).
    Ignore,
}

/// Estado mínimo de perfect negotiation para um par (o padrão do MDN, sem I/O).
#[derive(Debug, Clone)]
pub struct Negotiation {
    pub polite: bool,
    /// Uma oferta local está sendo criada/aplicada.
    pub making_offer: bool,
    /// Ignorando a oferta atual: candidatos com erro devem ser engolidos.
    pub ignore_offer: bool,
    /// Uma resposta remota está sendo aplicada.
    pub setting_remote_answer: bool,
}

impl Negotiation {
    pub fn new(me: &PeerId, other: &PeerId) -> Self {
        Self {
            polite: is_polite(me, other),
            making_offer: false,
            ignore_offer: false,
            setting_remote_answer: false,
        }
    }

    /// Decide o que fazer com uma descrição. `signaling_stable` é
    /// `signalingState == "stable"` na PeerConnection.
    pub fn on_description(&mut self, kind: SdpType, signaling_stable: bool) -> OnDescription {
        let is_offer = kind == SdpType::Offer;
        let ready = !self.making_offer && (signaling_stable || self.setting_remote_answer);
        let collision = is_offer && !ready;
        self.ignore_offer = !self.polite && collision;
        if self.ignore_offer {
            OnDescription::Ignore
        } else if collision {
            OnDescription::RollbackThenApply
        } else {
            self.setting_remote_answer = kind == SdpType::Answer;
            OnDescription::Apply
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn description_matches_browser_json() {
        let p = SignalPayload::Description {
            description: SessionDescription {
                kind: SdpType::Offer,
                sdp: "v=0\r\n".into(),
            },
            session: 2,
        };
        let j = serde_json::to_value(&p).unwrap();
        assert_eq!(
            j,
            serde_json::json!({"kind":"description","description":{"type":"offer","sdp":"v=0\r\n"},"session":2})
        );
        // rollback do navegador vem sem sdp
        let r: SessionDescription = serde_json::from_str(r#"{"type":"rollback"}"#).unwrap();
        assert_eq!(r.kind, SdpType::Rollback);
    }

    #[test]
    fn candidate_matches_browser_json() {
        let js = r#"{"kind":"candidate","candidate":{"candidate":"candidate:1 1 udp 2122260223 192.168.0.2 5000 typ host","sdpMid":"0","sdpMLineIndex":0,"usernameFragment":"abc"}}"#;
        let p: SignalPayload = serde_json::from_str(js).unwrap();
        let SignalPayload::Candidate { candidate, session } = &p else {
            panic!()
        };
        assert_eq!(candidate.sdp_mid.as_deref(), Some("0"));
        assert_eq!(candidate.sdp_m_line_index, Some(0));
        assert_eq!(*session, 0);
        let back: SignalPayload =
            serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);
        // fim dos candidatos
        let end: IceCandidate = serde_json::from_str(r#"{"candidate":""}"#).unwrap();
        assert_eq!(end, IceCandidate::default());
    }

    #[test]
    fn politeness_is_symmetric() {
        let a = PeerId::new("0a1b2c3d").unwrap();
        let b = PeerId::new("ff000001").unwrap();
        assert!(is_polite(&a, &b));
        assert!(!is_polite(&b, &a));
    }

    #[test]
    fn perfect_negotiation_collision() {
        let a = PeerId::new("aa").unwrap();
        let b = PeerId::new("bb").unwrap();
        let mut polite = Negotiation::new(&a, &b);
        let mut impolite = Negotiation::new(&b, &a);
        // os dois estão no meio de uma oferta: colisão
        polite.making_offer = true;
        impolite.making_offer = true;
        assert_eq!(
            polite.on_description(SdpType::Offer, false),
            OnDescription::RollbackThenApply
        );
        assert_eq!(
            impolite.on_description(SdpType::Offer, false),
            OnDescription::Ignore
        );
        assert!(impolite.ignore_offer);
        // sem colisão: aplica
        impolite.making_offer = false;
        assert_eq!(
            impolite.on_description(SdpType::Answer, false),
            OnDescription::Apply
        );
        assert!(impolite.setting_remote_answer);
        assert!(!impolite.ignore_offer);
        let mut fresh = Negotiation::new(&b, &a);
        assert_eq!(
            fresh.on_description(SdpType::Offer, true),
            OnDescription::Apply
        );
    }
}
