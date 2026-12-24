// Linux (Tauri): a tela, a câmera e o áudio do computador são capturados e
// codificados em Rust e vão direto ao WebRTC. Aqui a página recebe faixas que os representam,
// então o resto da interface e o LiveKit funcionam como nos outros sistemas.
(() => {
  const media = window.__tauriNativeMedia;
  if (!media || !window.__TAURI__ || !window.api) return;
  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;
  const live = new Map(); // id da fonte -> faixa
  const endedEarly = new Map(); // fontes que terminaram antes de a faixa existir

  const toError = (error) => (error?.name && error?.message
    ? new DOMException(error.message, error.name)
    : new DOMException(String(error), 'NotReadableError'));

  function finish(id, reason) {
    const track = live.get(id);
    if (!track) return;
    track.stop();
    // stop() não avisa ninguém; quem terminou foi o sistema, então avisa.
    track.dispatchEvent(Object.assign(new Event('ended'), { reason: reason || '' }));
  }

  function represent(id, track) {
    const stop = track.stop;
    live.set(id, track);
    Object.defineProperty(track, 'stop', {
      value() {
        if (!live.delete(id)) return;
        stop.call(track);
        void invoke('native_source_stop', { id });
      },
    });
    if (endedEarly.has(id)) {
      const reason = endedEarly.get(id);
      endedEarly.delete(id);
      setTimeout(() => finish(id, reason));
    }
    return track;
  }

  void listen('native-source-ended', ({ payload }) => {
    if (live.has(payload.id)) finish(payload.id, payload.error);
    else endedEarly.set(payload.id, payload.error);
  });

  const limit = (value) => {
    const n = typeof value === 'number' ? value : value?.max ?? value?.exact ?? value?.ideal;
    return n > 0 ? n : null;
  };

  async function capture(command, constraints, args = {}) {
    const video = typeof constraints === 'object' && constraints ? constraints : {};
    let source;
    try {
      source = await invoke(command, {
        ...args,
        options: {
          maxWidth: limit(video.width),
          maxHeight: limit(video.height),
          frameRate: limit(video.frameRate),
        },
      });
    } catch (error) {
      throw toError(error);
    }
    const { id, label, width, height, frameRate, surface, deviceId } = source;
    const track = media.nativeVideoTrack(id, {
      width, height, frameRate, ...(surface ? { displaySurface: surface } : { deviceId }),
    });
    Object.defineProperty(track, 'label', { value: label });
    return new MediaStream([represent(id, track)]);
  }

  // No protótipo, e não em navigator.mediaDevices: o WebKit descarta e recria esse
  // objeto na limpeza de memória, e uma troca feita nele sumiria junto.
  Object.assign(MediaDevices.prototype, {
    getDisplayMedia: async (options = {}) => capture('native_screen_start', options.video),
    // O app só abre a câmera; o microfone nunca é usado.
    getUserMedia: async ({ video } = {}) => {
      if (!video) throw new DOMException('Só a câmera está disponível.', 'NotSupportedError');
      return capture('native_camera_start', video, { device: video.deviceId?.exact || null });
    },
    enumerateDevices: async () => {
      const cameras = await invoke('native_camera_list').catch((error) => { throw toError(error); });
      return cameras.map(({ id, label }) => ({ kind: 'videoinput', deviceId: id, groupId: '', label }));
    },
  });
  // Ao carregar, o LiveKit embrulha o getUserMedia do objeto atual, e o embrulho
  // esconderia o do protótipo até o objeto ser recriado.
  delete navigator.mediaDevices?.getUserMedia;

  // O encoder nativo oferece estes codecs, em uma camada só.
  window.api.nativeVideoCodecs = ['h264', 'vp8'];
  window.api.captureScreenAudio = async () => {
    try {
      const id = await invoke('native_audio_start');
      return represent(id, media.nativeAudioTrack(id));
    } catch (error) {
      throw toError(error);
    }
  };
  window.api.localServer = {
    start: () => invoke('local_server_start'),
    stop: () => invoke('local_server_stop'),
    onProgress: (callback) => listen('local-server-progress', ({ payload }) => callback(payload)),
  };
  // A prévia decodifica o mesmo vídeo que vai para a sala, só enquanto aparece.
  window.api.setPreview = (track, enabled) => track?.__tauriNative?.setPreview?.(enabled);
})();
