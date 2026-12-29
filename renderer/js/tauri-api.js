// Mantém o contrato usado pela interface enquanto o shell migra de Electron.
if (!window.api && window.__TAURI__) {
  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;
  const currentWindow = window.__TAURI__.window.getCurrentWindow();
  let audioListener;
  let audioErrorListener;

  document.body.dataset.shell = 'tauri';
  document.getElementById('topbar').addEventListener('mousedown', (event) => {
    if (event.button === 0 && !event.target.closest('button')) {
      void currentWindow.startDragging();
    }
  });
  document.getElementById('btn-window-minimize').addEventListener('click', () => {
    void currentWindow.minimize();
  });
  document.getElementById('btn-window-maximize').addEventListener('click', () => {
    void currentWindow.toggleMaximize();
  });
  document.getElementById('btn-window-close').addEventListener('click', () => {
    void currentWindow.close();
  });
  // O menu do navegador tem "Recarregar", que derrubaria a sala. Nos campos de
  // texto ele fica, por causa de copiar e colar.
  document.addEventListener('contextmenu', (event) => {
    if (!event.target.closest?.('input, #chat-messages')) event.preventDefault();
  });
  const maximizeButton = document.getElementById('btn-window-maximize');
  const syncMaximizeButton = async () => {
    const maximized = await currentWindow.isMaximized();
    const label = maximized ? 'Restaurar' : 'Maximizar';
    maximizeButton.setAttribute('aria-label', label);
    maximizeButton.title = label;
    maximizeButton.querySelector('use').setAttribute('href', maximized ? '#i-restore' : '#i-maximize');
  };
  void syncMaximizeButton();
  void currentWindow.onResized(() => { void syncMaximizeButton(); });

  window.api = {
    localServer: {
      start: (ask) => invoke('local_server_start', { ask }),
      stop: () => invoke('local_server_stop'),
      tailscale: () => invoke('tailscale_status'),
      openTailscale: (share) => invoke('tailscale_open', { share }),
      onProgress: (callback) => listen('local-server-progress', ({ payload }) => callback(payload)),
    },
    paintWindow: (style) => invoke('paint_window', { style }),
    copyRoomName: (roomName) => navigator.clipboard.writeText(roomName),
    listSources: () => invoke('list_sources'),
    selectSource: (sourceId) => invoke('select_source', { sourceId }),
    startScreenAudio: () => invoke('start_screen_audio'),
    stopScreenAudio: () => invoke('stop_screen_audio'),
    onScreenAudioChunk: async (callback) => {
      if (audioListener) audioListener();
      audioListener = await listen('screen-audio-chunk', ({ payload }) => {
        callback(Uint8Array.from(payload).buffer);
      });
    },
    removeScreenAudioChunkListener: () => {
      if (audioListener) audioListener();
      audioListener = null;
    },
    onScreenAudioError: async (callback) => {
      if (audioErrorListener) audioErrorListener();
      audioErrorListener = await listen('screen-audio-error', ({ payload }) => callback(payload));
      return () => {
        if (audioErrorListener) audioErrorListener();
        audioErrorListener = null;
      };
    },
    getToken: (params) => invoke('get_token', { params }),
    loadLegacySettings: () => invoke('load_legacy_settings'),
    exportNativeSettings: (settings) => invoke('save_native_settings', { settings }),
    checkServer: (serverUrl) => invoke('check_server', { serverUrl }),
    openGpuDiagnostics: () => invoke('open_gpu_diagnostics'),
    getGpuStatus: () => invoke('get_gpu_status'),
    getAppInfo: () => invoke('get_app_info'),
    getUpdaterStatus: () => invoke('updater_get_status'),
    checkForUpdates: () => invoke('updater_check'),
    downloadUpdate: () => invoke('updater_download'),
    installUpdate: () => invoke('updater_install'),
    onUpdaterStatus: (callback) => {
      let unlisten;
      void listen('updater-status', ({ payload }) => callback(payload))
        .then((stop) => { unlisten = stop; });
      return () => { if (unlisten) unlisten(); };
    },
  };
}
