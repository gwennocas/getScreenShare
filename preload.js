// Ponte segura entre a interface (renderer) e o processo principal.
const { contextBridge, ipcRenderer } = require('electron');

let screenAudioChunkListener = null;

contextBridge.exposeInMainWorld('api', {
  paintWindow: (style) => ipcRenderer.invoke('paint-window', style),
  copyRoomName: (roomName) => ipcRenderer.invoke('copy-room-name', roomName),
  listSources: () => ipcRenderer.invoke('list-sources'),
  selectSource: (sourceId, audio) => ipcRenderer.invoke('select-source', { sourceId, audio }),
  startScreenAudio: () => ipcRenderer.invoke('start-screen-audio'),
  stopScreenAudio: () => ipcRenderer.invoke('stop-screen-audio'),
  onScreenAudioChunk: (callback) => {
    if (screenAudioChunkListener) ipcRenderer.removeListener('screen-audio-chunk', screenAudioChunkListener);
    screenAudioChunkListener = (_event, data) => { if (typeof callback === 'function') callback(data); };
    ipcRenderer.on('screen-audio-chunk', screenAudioChunkListener);
  },
  removeScreenAudioChunkListener: () => {
    if (screenAudioChunkListener) ipcRenderer.removeListener('screen-audio-chunk', screenAudioChunkListener);
    screenAudioChunkListener = null;
  },
  onScreenAudioError: (callback) => {
    if (typeof callback !== 'function') return () => {};
    const listener = (_event, message) => callback(message);
    ipcRenderer.on('screen-audio-error', listener);
    return () => ipcRenderer.removeListener('screen-audio-error', listener);
  },
  getToken: (params) => ipcRenderer.invoke('get-token', params),
  exportNativeSettings: (settings) => ipcRenderer.invoke('settings:export-native', settings),
  checkServer: (serverUrl) => ipcRenderer.invoke('check-server', serverUrl),
  openGpuDiagnostics: () => ipcRenderer.invoke('open-gpu-diagnostics'),
  getGpuStatus: () => ipcRenderer.invoke('get-gpu-status'),
  getAppInfo: () => ipcRenderer.invoke('get-app-info'),
  getUpdaterStatus: () => ipcRenderer.invoke('updater:get-status'),
  checkForUpdates: () => ipcRenderer.invoke('updater:check'),
  downloadUpdate: () => ipcRenderer.invoke('updater:download'),
  installUpdate: () => ipcRenderer.invoke('updater:install'),
  onUpdaterStatus: (callback) => {
    if (typeof callback !== 'function') return () => {};
    const listener = (_event, state) => callback(state);
    ipcRenderer.on('updater:status', listener);
    return () => ipcRenderer.removeListener('updater:status', listener);
  },
});
