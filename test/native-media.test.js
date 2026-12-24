const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { join } = require('node:path');

const source = readFileSync(join(__dirname, '../renderer/js/native-media.js'), 'utf8');

class FakeTrack extends EventTarget {
  stopped = 0;
  stop() { this.stopped += 1; }
}

function load(commands = {}) {
  class MediaDevices {
    async getDisplayMedia() { throw new Error('captura do navegador'); }
    async getUserMedia() { throw new Error('câmera do navegador'); }
    async enumerateDevices() { throw new Error('lista do navegador'); }
  }
  const calls = [];
  const listeners = {};
  const window = {
    api: {},
    __TAURI__: {
      core: {
        invoke: async (command, args) => {
          calls.push([command, args]);
          return commands[command]?.(args);
        },
      },
      event: { listen: async (name, handler) => { listeners[name] = handler; } },
    },
    __tauriNativeMedia: { nativeVideoTrack: () => new FakeTrack(), nativeAudioTrack: () => new FakeTrack() },
  };
  class MediaStream {
    constructor(tracks) { this.tracks = tracks; }
    getVideoTracks() { return this.tracks; }
  }
  // O webrtc-adapter, dentro do LiveKit, embrulha o método do objeto atual.
  const mediaDevices = new MediaDevices();
  const original = mediaDevices.getUserMedia.bind(mediaDevices);
  mediaDevices.getUserMedia = (constraints) => original(constraints);
  runInNewContext(source, { window, navigator: { mediaDevices }, MediaDevices, MediaStream, DOMException, Event, setTimeout });
  return {
    calls,
    window,
    // O WebKit recria navigator.mediaDevices quando quer; cada uso é um objeto novo.
    share: (options) => new MediaDevices().getDisplayMedia(options),
    camera: (options, devices = new MediaDevices()) => devices.getUserMedia(options),
    mediaDevices,
    devices: () => new MediaDevices().enumerateDevices(),
    end: (id, error) => listeners['native-source-ended']({ payload: { id, error } }),
  };
}

const screen = { id: 7, width: 1920, height: 1080, frameRate: 60, surface: 'monitor', label: 'Tela' };

test('a captura nativa vale mesmo quando o navegador recria mediaDevices', async () => {
  const app = load({ native_screen_start: () => screen });
  const stream = await app.share({ video: { width: { max: 1280 }, height: 720, frameRate: { ideal: 30 } } });
  assert.equal(stream.getVideoTracks()[0].label, 'Tela');
  assert.equal(JSON.stringify(app.calls), JSON.stringify([
    ['native_screen_start', { options: { maxWidth: 1280, maxHeight: 720, frameRate: 30 } }],
  ]));
});

test('parar a faixa encerra a captura uma vez só', async () => {
  const app = load({ native_screen_start: () => screen });
  const [track] = (await app.share()).getVideoTracks();
  track.stop();
  track.stop();
  assert.equal(track.stopped, 1);
  assert.equal(app.calls.filter(([command]) => command === 'native_source_stop').length, 1);
});

test('captura encerrada pelo sistema avisa a página', async () => {
  const app = load({ native_screen_start: () => screen });
  const [track] = (await app.share()).getVideoTracks();
  let reason;
  track.addEventListener('ended', (event) => { reason = event.reason; });
  app.end(7, 'A tela foi desconectada.');
  assert.equal(reason, 'A tela foi desconectada.');
  assert.equal(track.stopped, 1);
});

test('captura que termina antes de a faixa existir também avisa', async () => {
  let app;
  app = load({ native_screen_start: () => { app.end(7, ''); return screen; } });
  const [track] = (await app.share()).getVideoTracks();
  await new Promise((resolve) => { track.addEventListener('ended', resolve); });
  assert.equal(track.stopped, 1);
});

test('recusa no portal vira o erro que a interface espera', async () => {
  const app = load({ native_screen_start: () => { throw { name: 'NotAllowedError', message: 'Cancelado' }; } });
  await assert.rejects(app.share(), { name: 'NotAllowedError', message: 'Cancelado' });
});

test('a câmera também é nativa, e só uma escolha explícita exige um aparelho', async () => {
  const app = load({
    native_camera_list: () => [{ id: 'usb-1', label: 'Webcam USB' }],
    native_camera_start: () => ({ id: 'camera-1', width: 1280, height: 720, frameRate: 30, label: 'Webcam USB', deviceId: 'usb-1' }),
  });
  const [device] = await app.devices();
  assert.deepEqual([device.kind, device.deviceId, device.label], ['videoinput', 'usb-1', 'Webcam USB']);
  const size = { width: { ideal: 1280 }, height: { ideal: 720 } };
  await app.camera({ video: { ...size, deviceId: { exact: 'usb-1' } } });
  await app.camera({ video: { ...size, deviceId: { ideal: 'default' } } }); // o padrão do LiveKit
  await app.camera({ video: true }, app.mediaDevices); // o objeto que o LiveKit embrulhou
  assert.deepEqual(
    app.calls.filter(([command]) => command === 'native_camera_start').map(([, { device: id, options }]) => [id, options.maxWidth]),
    [['usb-1', 1280], [null, 1280], [null, null]],
  );
  await assert.rejects(app.camera({ audio: true }), { name: 'NotSupportedError' });
});

test('câmera desconectada avisa a página', async () => {
  const app = load({ native_camera_start: () => ({ id: 'camera-1', width: 640, height: 480, frameRate: 30, label: 'Webcam' }) });
  const [track] = (await app.camera({ video: true })).getVideoTracks();
  const ended = new Promise((resolve) => { track.addEventListener('ended', resolve); });
  app.end('camera-1', 'A câmera foi desligada.');
  assert.equal((await ended).reason, 'A câmera foi desligada.');
});
