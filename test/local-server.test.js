const { test } = require('node:test');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { join } = require('node:path');

const read = (name) => readFileSync(join(__dirname, '..', name), 'utf8');
const plain = (value) => JSON.parse(JSON.stringify(value));

/** Um elemento com o mínimo que o módulo usa. */
function element() {
  const handlers = {};
  return {
    value: '', textContent: '', options: [],
    addEventListener: (event, handler) => { handlers[event] = handler; },
    fire: (event) => handlers[event]?.(),
    replaceChildren(...options) { this.options = options; this.value = options[0]?.value ?? ''; },
    closest() { return this.label ??= {}; },
  };
}

function load(api, settings = {}) {
  const els = Object.fromEntries(['option', 'toggle', 'panel', 'status', 'ready', 'network', 'code', 'copy', 'port', 'hosted', 'firewall']
    .map((name) => [name, element()]));
  const copied = [];
  const state = { localServer: false, localServerNetwork: '', serverUrl: 'https://tokens.exemplo', accessCode: 'x', ...settings };
  const context = { URL, URLSearchParams, document: { createElement: () => ({}) } };
  runInNewContext(`${read('renderer/js/local-server.js')}
    globalThis.exports = { inviteLink, readInvite, createLocalServer };`, context);
  const server = context.exports.createLocalServer({
    api, els, getSettings: () => state, saveSettings: (patch) => Object.assign(state, patch),
    getRoom: () => 'Sala da Júlia', copy: (link) => copied.push(link),
  });
  return { ...context.exports, server, els, state, copied };
}

const networks = [
  { label: 'Rede local', ip: '192.168.0.12', url: 'http://192.168.0.12:8787' },
  { label: 'Tailscale', ip: '100.1.2.3', url: 'http://100.1.2.3:8787' },
];
const info = { url: 'http://127.0.0.1:8787', code: 'abcd-efgh', networks };
const working = (extra = {}) => ({ start: async () => info, stop: async () => {}, onProgress() {}, ...extra });
const settle = () => new Promise((resolve) => setImmediate(resolve));

test('o convite vai e volta em um link só', () => {
  const { inviteLink, readInvite } = load(null);
  const link = inviteLink('http://192.168.0.12:8787', 'abcd-efgh', 'Sala da Júlia & cia');
  assert.equal(new URL(link).search, '', 'o código não pode ir na busca, que o servidor registra');
  assert.deepEqual(plain(readInvite(`  ${link}\n`)), {
    serverUrl: 'http://192.168.0.12:8787', accessCode: 'abcd-efgh', room: 'Sala da Júlia & cia',
  });
  assert.equal(readInvite(inviteLink('http://a:1', 'c', '')).room, '');
  for (const text of ['sala-da-gwen', 'https://tokens.exemplo', 'https://a/#outra=1', 'javascript:x#codigo=1', '', null]) {
    assert.equal(readInvite(text), null, String(text));
  }
});

test('sem o recurso, nada aparece e o servidor configurado continua valendo', async () => {
  const { server, els } = load(undefined, { localServer: true });
  await server.refresh();
  assert.equal(els.option.hidden, true);
  assert.equal(els.hosted.hidden, false);
  assert.equal(server.invite(), null);
  assert.deepEqual(plain(await server.address()), { serverUrl: 'https://tokens.exemplo', accessCode: 'x' });
});

test('ligado, o token vem deste computador e o convite usa a rede escolhida', async () => {
  const { server, els, state, copied, readInvite } = load(working());
  els.toggle.checked = true;
  els.toggle.fire('change');
  await settle();
  assert.equal(state.localServer, true);
  assert.equal(els.hosted.hidden, true);
  assert.equal(els.ready.hidden, false);
  assert.deepEqual(plain(await server.address()), { serverUrl: info.url, accessCode: info.code });
  assert.equal(readInvite(server.invite()).serverUrl, networks[0].url);

  els.network.value = networks[1].url;
  els.network.fire('change');
  await server.refresh();
  els.copy.fire('click');
  assert.equal(readInvite(copied[0]).serverUrl, networks[1].url);
  assert.equal(readInvite(copied[0]).room, 'Sala da Júlia');

  await server.turnOff();
  assert.equal(server.invite(), null);
  assert.equal(els.hosted.hidden, false);
});

test('desligar durante o download não traz o servidor de volta', async () => {
  let finish;
  const { server, els } = load(working({ start: () => new Promise((resolve) => { finish = resolve; }) }));
  els.toggle.checked = true;
  els.toggle.fire('change');
  await server.turnOff();
  finish(info);
  await settle();
  assert.equal(els.panel.hidden, true);
  assert.equal(server.invite(), null);
});

test('a falha ao ligar aparece nas configurações e ao entrar', async () => {
  const { server, els } = load(working({ start: async () => { throw 'Sem internet.'; } }), { localServer: true });
  await server.refresh();
  assert.equal(els.status.textContent, 'Sem internet.');
  await assert.rejects(server.address());
});

test('a página do celular trava a mesma versão do LiveKit que o app embute', () => {
  const [, expected] = read('server/mobile/index.html').match(/livekit-client\.umd\.js" integrity="sha384-([^"]+)"/);
  const library = readFileSync(join(__dirname, '../node_modules/livekit-client/dist/livekit-client.umd.js'));
  assert.equal(createHash('sha384').update(library).digest('base64'), expected);
});

test('reconhece convites que passam pela Tailscale', () => {
  const context = {};
  runInNewContext(`${read('renderer/js/local-server.js')}\nthis.check = isTailscaleUrl;`, context);
  for (const url of ['http://100.64.0.1:8787', 'http://100.127.9.9:8787', 'http://pc.rede.ts.net:8787']) {
    assert.equal(context.check(url), true, url);
  }
  for (const url of ['http://100.63.0.1:8787', 'http://100.128.0.1', 'http://192.168.0.2:8787', 'https://tokens.exemplo']) {
    assert.equal(context.check(url), false, url);
  }
});

test('só pede o firewall quando a pessoa liga a opção ou clica no botão', async () => {
  const asked = [];
  const api = {
    onProgress() {}, stop: async () => {},
    start: async (ask) => { asked.push(ask); return { url: 'http://127.0.0.1:8787', code: 'a', networks: [], firewall: false }; },
  };
  const { server, els } = load(api);
  els.toggle.checked = true;
  await els.toggle.fire('change');
  await server.refresh();
  await els.firewall.fire('click');
  assert.deepEqual(asked, [true, false, true]);
  assert.equal(els.firewall.hidden, false);
});
