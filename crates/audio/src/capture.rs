//! Som do computador (WASAPI process loopback, Windows 10 2004+) sem um processo e seus filhos.
//! Adaptado de wasapi-loopback; licenças em third_party/wasapi-loopback.

use std::mem::{size_of, ManuallyDrop};
use std::sync::mpsc::{channel, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{implement, IUnknown, Interface, HRESULT, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE, S_OK, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, BLOB, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{
    CreateEventW, OpenProcess, SetEvent, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE,
};
use windows::Win32::System::Variant::VT_BLOB;

use crate::{CHANNELS, SAMPLE_RATE};

const BITS_PER_SAMPLE: u16 = 32;
const BLOCK_ALIGN: u16 = CHANNELS as u16 * BITS_PER_SAMPLE / 8;
/// Entrega em pedaços de 10 ms.
const CHUNK_SAMPLES: usize = 480 * CHANNELS;
const STOP_JOIN_TIMEOUT: Duration = Duration::from_millis(1500);

/// Recebe PCM f32 estéreo 48 kHz intercalado, 10 ms por chamada, numa thread da captura.
pub type OnChunk = Box<dyn FnMut(&[f32]) + Send + 'static>;

fn wave_format() -> WAVEFORMATEXTENSIBLE {
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: CHANNELS as u16,
            nSamplesPerSec: SAMPLE_RATE,
            wBitsPerSample: BITS_PER_SAMPLE,
            nBlockAlign: BLOCK_ALIGN,
            nAvgBytesPerSec: SAMPLE_RATE * BLOCK_ALIGN as u32,
            cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: BITS_PER_SAMPLE,
        },
        dwChannelMask: 0x3, // frente esquerda + direita
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct CompletionHandler {
    done: HANDLE,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for CompletionHandler_Impl {
    fn ActivateCompleted(
        &self,
        _operation: windows::core::Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        unsafe {
            let _ = SetEvent(self.done);
        }
        Ok(())
    }
}

/// `None` quando o Windows não suporta process loopback (anterior ao 2004) ou a ativação falha.
unsafe fn activate_excluding_tree(exclude_root_pid: u32) -> Option<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: exclude_root_pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // O PROPVARIANT aponta para a pilha e não deve liberar essa memória.
    let mut prop = ManuallyDrop::new(PROPVARIANT::default());
    {
        let pv = &mut prop.Anonymous.Anonymous;
        pv.vt = VT_BLOB;
        pv.Anonymous.blob = BLOB {
            cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            pBlobData: &mut params as *mut _ as *mut u8,
        };
    }

    let done = CreateEventW(None, true, false, PCWSTR::null()).ok()?;
    let handler: IActivateAudioInterfaceCompletionHandler = CompletionHandler { done }.into();
    let operation = ActivateAudioInterfaceAsync(
        VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        &IAudioClient::IID,
        Some(&*prop),
        &handler,
    );
    let wait = operation
        .as_ref()
        .map(|_| WaitForSingleObject(done, INFINITE));
    let _ = CloseHandle(done);
    if wait.ok()? != WAIT_OBJECT_0 {
        return None;
    }

    let mut hr: HRESULT = E_FAIL;
    let mut iface: Option<IUnknown> = None;
    operation
        .ok()?
        .GetActivateResult(&mut hr, &mut iface)
        .ok()?;
    if hr != S_OK {
        return None;
    }
    let client: IAudioClient = iface?.cast().ok()?;
    let wfx = wave_format();
    client
        .Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            0, // tamanho do buffer: padrão do mixer no modo por eventos
            0,
            &wfx as *const _ as *const WAVEFORMATEX,
            None,
        )
        .ok()?;
    Some(client)
}

struct OwnedHandle(HANDLE);
// Eventos e handles de processo do Windows podem ser usados de qualquer thread.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

unsafe fn capture_loop(
    client: IAudioClient,
    mut on_chunk: OnChunk,
    stop: HANDLE,
    excluded: HANDLE,
    ready: Sender<bool>,
) {
    let Ok(audio_event) = CreateEventW(None, false, false, PCWSTR::null()) else {
        return;
    };
    let audio_event = OwnedHandle(audio_event);
    if client.SetEventHandle(audio_event.0).is_err() {
        return;
    }
    let Ok(capture) = client.GetService::<IAudioCaptureClient>() else {
        return;
    };
    if client.Start().is_err() {
        return;
    }
    if WaitForSingleObject(excluded, 0) != WAIT_TIMEOUT {
        let _ = client.Stop();
        return;
    }
    let _ = ready.send(true);
    let mut acc: Vec<f32> = Vec::with_capacity(CHUNK_SAMPLES * 2);

    'capture: loop {
        // Para no pedido de parada ou quando o processo excluído fecha (sem ele a exclusão some).
        if WaitForSingleObject(stop, 0) == WAIT_OBJECT_0
            || WaitForSingleObject(excluded, 0) != WAIT_TIMEOUT
        {
            break;
        }
        let _ = WaitForSingleObject(audio_event.0, 100);
        loop {
            match capture.GetNextPacketSize() {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => break 'capture,
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            if capture
                .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                .is_err()
            {
                break 'capture;
            }
            let samples = frames as usize * CHANNELS;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                acc.resize(acc.len() + samples, 0.0);
            } else {
                let bytes = std::slice::from_raw_parts(data, samples * 4);
                acc.extend(
                    bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| f32::from_le_bytes(*b)),
                );
            }
            if capture.ReleaseBuffer(frames).is_err() {
                break 'capture;
            }
            let whole = acc.len() / CHUNK_SAMPLES * CHUNK_SAMPLES;
            for chunk in acc[..whole].as_chunks::<CHUNK_SAMPLES>().0 {
                on_chunk(chunk);
            }
            acc.drain(..whole);
        }
    }
    let _ = client.Stop();
}

/// Captura em andamento; para ao ser descartada.
pub struct LoopbackCapture {
    stop: std::sync::Arc<OwnedHandle>,
    join: Option<JoinHandle<()>>,
}

impl LoopbackCapture {
    /// Captura todo o som do computador menos o de `exclude_root_pid` e seus filhos.
    /// A captura termina sozinha quando esse processo fecha; veja [`Self::is_running`].
    pub fn start(exclude_root_pid: u32, on_chunk: OnChunk) -> Result<Self, String> {
        let stop = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .map_err(|_| "Não foi possível iniciar a captura de áudio.")?;
        let stop = std::sync::Arc::new(OwnedHandle(stop));
        let excluded = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, exclude_root_pid) }
            .map(OwnedHandle)
            .map_err(|_| "O processo a excluir do áudio não está aberto.")?;
        let (tx, rx) = channel();
        let thread_stop = stop.clone();
        let join = std::thread::spawn(move || unsafe {
            // Move os donos inteiros para a thread (não só o HANDLE de dentro).
            let (thread_stop, excluded) = (thread_stop, excluded);
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            match activate_excluding_tree(exclude_root_pid) {
                Some(client) => capture_loop(client, on_chunk, thread_stop.0, excluded.0, tx),
                None => drop(tx),
            }
            if com {
                CoUninitialize();
            }
        });
        let capture = Self {
            stop,
            join: Some(join),
        };
        if rx.recv().unwrap_or(false) {
            Ok(capture)
        } else {
            Err("Não foi possível excluir o Discord do áudio (requer Windows 10 2004 ou mais novo).".into())
        }
    }

    pub fn is_running(&self) -> bool {
        self.join.as_ref().is_some_and(|j| !j.is_finished())
    }
}

impl Drop for LoopbackCapture {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(self.stop.0);
        }
        let Some(join) = self.join.take() else { return };
        let deadline = Instant::now() + STOP_JOIN_TIMEOUT;
        while !join.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if join.is_finished() {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    #[test]
    fn refuses_nonexistent_excluded_process() {
        assert!(LoopbackCapture::start(u32::MAX, Box::new(|_| {})).is_err());
    }

    #[test]
    #[ignore = "requer dispositivo de áudio no Windows"]
    fn stops_when_excluded_process_exits() {
        let mut child = Command::new(std::env::var_os("ComSpec").unwrap())
            .args(["/c", "ping", "127.0.0.1", "-n", "30"])
            .creation_flags(0x08000000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let capture = LoopbackCapture::start(
            child.id(),
            Box::new(|chunk| {
                assert_eq!(chunk.len(), CHUNK_SAMPLES);
            }),
        )
        .expect("a captura de teste não iniciou");
        assert!(capture.is_running());
        child.kill().unwrap();
        child.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while capture.is_running() {
            assert!(
                Instant::now() < deadline,
                "captura continuou após o processo excluído terminar"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
