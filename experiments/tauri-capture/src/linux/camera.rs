//! Câmera: lista os aparelhos e abre o escolhido. Daí em diante o caminho da
//! imagem é o mesmo da tela.

use super::{capture::Limits, encoder, MediaError};
use gstreamer as gst;

use gst::prelude::*;

pub struct Camera {
    /// Igual entre uma execução e outra, para lembrar a escolha.
    pub id: String,
    pub label: String,
    device: gst::Device,
}

impl Camera {
    pub fn all() -> Vec<Self> {
        let monitor = gst::DeviceMonitor::new();
        monitor.add_filter(Some("Video/Source"), None);
        if monitor.start().is_err() {
            return Vec::new();
        }
        let found = monitor
            .devices()
            .into_iter()
            .filter_map(Self::from_device)
            .collect();
        monitor.stop();
        found
    }

    fn from_device(device: gst::Device) -> Option<Self> {
        let label = device.display_name().to_string();
        let properties = device.properties();
        let text = |name: &str| properties.as_ref()?.get::<String>(name).ok();
        // Para o PipeWire, uma tela compartilhada também é uma fonte de vídeo.
        let pipewire = text("node.name");
        if pipewire.is_some() && text("media.role").as_deref() != Some("Camera") {
            return None;
        }
        let id = pipewire
            .or_else(|| text("device.bus_path"))
            .or_else(|| text("api.v4l2.path"))
            .unwrap_or_else(|| label.clone());
        Some(Self { id, label, device })
    }

    /// A câmera escolhida ou, sem escolha, a primeira.
    pub fn find(id: Option<&str>) -> Result<Self, MediaError> {
        let mut cameras = Self::all().into_iter();
        match id {
            Some(id) => cameras
                .find(|camera| camera.id == id)
                .ok_or_else(|| MediaError::not_found("A câmera escolhida não está conectada.")),
            None => cameras
                .next()
                .ok_or_else(|| MediaError::not_found("Nenhuma câmera foi encontrada.")),
        }
    }

    /// Os elementos que entregam a imagem da câmera, já sem compressão.
    pub fn open(&self, limits: Limits) -> Result<Vec<gst::Element>, String> {
        let source = self
            .device
            .create_element(None)
            .map_err(|_| "o aparelho não respondeu".to_string())?;
        let mut chain = vec![source];
        if let Some(format) = self.device.caps().and_then(|c| best_format(&c, limits)) {
            let compressed = format.structure(0).is_some_and(|s| s.name() == JPEG);
            chain.push(encoder::caps_filter(&format)?);
            if compressed {
                chain.push(
                    encoder::make("jpegdec", &[]).or_else(|_| encoder::make("avdec_mjpeg", &[]))?,
                );
            }
        }
        Ok(chain)
    }
}

const RAW: &str = "video/x-raw";
const JPEG: &str = "image/jpeg";

/// O modo mais próximo do pedido, com a fluidez em primeiro lugar: em 720p,
/// muitas webcams só passam de 10 quadros por segundo em MJPEG.
fn best_format(offered: &gst::Caps, limits: Limits) -> Option<gst::Caps> {
    let (width, height) = limits.size.unwrap_or((1280, 720));
    let (width, height) = (width as i32, height as i32);
    let fps = limits.fps.round() as i32;
    offered
        .iter_with_features()
        .filter(|(mode, memory)| {
            [RAW, JPEG].contains(&mode.name().as_str()) && memory.contains("memory:SystemMemory")
        })
        .map(|(mode, _)| {
            let mut mode = mode.to_owned();
            mode.fixate_field_nearest_int("width", width);
            mode.fixate_field_nearest_int("height", height);
            mode.fixate_field_nearest_fraction("framerate", gst::Fraction::new(fps, 1));
            mode
        })
        .min_by_key(|mode| {
            let side = |name| i64::from(mode.get::<i32>(name).unwrap_or(0));
            let rate = mode
                .get::<gst::Fraction>("framerate")
                .map_or(0, |f| (f.numer() + f.denom() / 2) / f.denom().max(1));
            let area = side("width") * side("height");
            (
                (fps - rate).max(0),
                (area - i64::from(width) * i64::from(height)).abs(),
                mode.name() != RAW,
            )
        })
        .map(|mode| gst::Caps::builder_full().structure(mode).build())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn pick(offered: &str, size: (u32, u32)) -> String {
        gst::init().unwrap();
        let limits = Limits {
            size: Some(size),
            fps: 30.0,
        };
        let caps = best_format(&gst::Caps::from_str(offered).unwrap(), limits).unwrap();
        let mode = caps.structure(0).unwrap();
        format!(
            "{} {}x{} {}",
            mode.name(),
            mode.get::<i32>("width").unwrap(),
            mode.get::<i32>("height").unwrap(),
            mode.get::<gst::Fraction>("framerate").unwrap(),
        )
    }

    #[test]
    fn prefers_smooth_modes_close_to_the_requested_size() {
        // Webcam USB comum: crua em 720p, só 10 quadros por segundo.
        let webcam = "video/x-raw, format=YUY2, width=1280, height=720, framerate={10/1, 5/1}; \
                      video/x-raw, format=YUY2, width=640, height=480, framerate={30/1, 15/1}; \
                      image/jpeg, width=1920, height=1080, framerate=30/1; \
                      image/jpeg, width=1280, height=720, framerate={30/1, 15/1}; \
                      image/jpeg, width=640, height=480, framerate=30/1";
        assert_eq!(pick(webcam, (1280, 720)), "image/jpeg 1280x720 30");
        assert_eq!(pick(webcam, (640, 480)), "video/x-raw 640x480 30");

        // Câmera USB 3 ou virtual: o mesmo modo cru dispensa descomprimir.
        let fast = "image/jpeg, width=1280, height=720, framerate=30/1; \
                    video/x-raw, format=NV12, width=1280, height=720, framerate={60/1, 30/1}";
        assert_eq!(pick(fast, (1280, 720)), "video/x-raw 1280x720 30");

        // Faixas contínuas, e um modo que mora na placa de vídeo.
        let ranges = "video/x-raw(memory:DMABuf), format=DMA_DRM, width=1280, height=720, framerate=30/1; \
                      video/x-raw, format=I420, width=[16, 4096], height=[16, 4096], framerate=[1/1, 120/1]";
        assert_eq!(pick(ranges, (1280, 720)), "video/x-raw 1280x720 30");

        // Uma tela, que não informa a taxa.
        let still = "video/x-raw, format=BGRx, width=1920, height=1080, framerate=0/1";
        assert_eq!(pick(still, (1280, 720)), "video/x-raw 1920x1080 0");
    }
}
