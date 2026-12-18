// Testes do servidor de tokens: sobe o index.js de verdade numa porta livre.
const { test, before, after } = require('node:test');
const assert = require('node:assert');
const { spawn } = require('node:child_process');
const net = require('node:net');
const path = require('node:path');

let child;
let base;

function freePort() {
  return new Promise((resolve) => {
    const s = net.createServer().listen(0, () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
  });
}

before(async () => {
  const port = await freePort();
  base = `http://127.0.0.1:${port}`;
  child = spawn(process.execPath, [path.join(__dirname, '..', 'index.js')], {
    env: {
      PATH: process.env.PATH,
      PORT: String(port),
      LIVEKIT_URL: 'wss://exemplo.invalid',
      LIVEKIT_API_KEY: 'chave',
      LIVEKIT_API_SECRET: 'segredo-de-teste-com-tamanho-suficiente',
      ACCESS_CODE: 'codigo-certo',
      TRUST_PROXY: '1',
    },
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  await new Promise((resolve, reject) => {
    child.stdout.on('data', (d) => String(d).includes('ouvindo') && resolve());
    child.on('exit', (code) => reject(new Error(`servidor saiu com código ${code}`)));
  });
});

after(() => child && child.kill());

function token(body, forwardedFor) {
  return fetch(`${base}/token`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-forwarded-for': forwardedFor },
    body: typeof body === 'string' ? body : JSON.stringify(body),
  });
}

const ok = { room: 'sala', identity: 'gwen', accessCode: 'codigo-certo' };

test('código certo devolve token', async () => {
  const res = await token(ok, '10.0.0.1');
  assert.strictEqual(res.status, 200);
  assert.ok((await res.json()).token);
});

test('código errado devolve 401', async () => {
  const res = await token({ ...ok, accessCode: 'errado' }, '10.0.0.2');
  assert.strictEqual(res.status, 401);
});

test('corpo grande demais devolve 413', async () => {
  const res = await token(JSON.stringify({ ...ok, name: 'x'.repeat(10_000) }), '10.0.0.3');
  assert.strictEqual(res.status, 413);
});

test('inventar o começo do x-forwarded-for não escapa do limite', async () => {
  const statuses = [];
  for (let i = 0; i < 31; i++) {
    // o atacante troca o primeiro endereço a cada tentativa; o proxy acrescenta o real no fim
    const res = await token({ ...ok, accessCode: `chute-${i}` }, `1.2.3.${i}, 10.0.0.4`);
    statuses.push(res.status);
  }
  assert.deepStrictEqual(statuses.slice(0, 30), Array(30).fill(401));
  assert.strictEqual(statuses[30], 429);
});

test('outro endereço real tem seu próprio limite', async () => {
  const res = await token(ok, '10.0.0.5');
  assert.strictEqual(res.status, 200);
});
