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
  runInNewContext(source, { window, MediaDevices, MediaStream, DOMException, Event, setTimeout });
  return {
    calls,
    window,
    // O WebKit recria navigator.mediaDevices quando quer; cada uso é um objeto novo.
    share: (options) => new MediaDevices().getDisplayMedia(options),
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
