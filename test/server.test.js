const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const { createHmac } = require('node:crypto');
const { spawn } = require('node:child_process');
const { join } = require('node:path');

const env = {
  LIVEKIT_URL: 'wss://exemplo.livekit.cloud', LIVEKIT_API_KEY: 'chave', LIVEKIT_API_SECRET: 'segredo', ACCESS_CODE: 'código secreto',
};
const pedido = { room: 'cinema de sexta', identity: 'gwen-1', name: 'Gwen', accessCode: env.ACCESS_CODE };
let app;
before(async () => { app = await import('../server/app.js'); });

async function post(body, { vars = env, limited = () => false } = {}) {
  const request = new Request('https://servidor/token', { method: 'POST', body: typeof body === 'string' ? body : JSON.stringify(body) });
  const response = await app.handle(request, vars, limited);
  return { status: response.status, body: await response.json() };
}

function open(token) {
  const [head, body, signature] = token.split('.');
  assert.equal(signature, createHmac('sha256', env.LIVEKIT_API_SECRET).update(`${head}.${body}`).digest('base64url'));
  return [head, body].map((part) => JSON.parse(Buffer.from(part, 'base64url')));
}

test('entrega um token assinado, válido por duas horas', async () => {
  const { status, body } = await post({ ...pedido, room: 'Sala da Júlia', name: 'Júlia 🎬' });
  assert.equal(status, 200);
  assert.equal(body.url, env.LIVEKIT_URL);
  const [head, claims] = open(body.token);
  assert.equal(head.alg, 'HS256');
  assert.equal(claims.iss, 'chave');
  assert.equal(claims.sub, 'gwen-1');
  assert.equal(claims.name, 'Júlia 🎬');
  assert.equal(claims.exp - claims.nbf, 7200);
  assert.deepEqual(claims.video, { roomJoin: true, room: 'Sala da Júlia', canPublish: true, canPublishData: true, canSubscribe: true });
});

test('quem só assiste não pode transmitir', async () => {
  const { body } = await post({ ...pedido, role: 'viewer' });
  assert.equal(open(body.token)[1].video.canPublish, false);
});

test('recusa pedidos inválidos', async () => {
  const cases = [
    [401, { ...pedido, accessCode: 'errado' }], [401, { ...pedido, accessCode: undefined }],
    [400, { ...pedido, room: '../x' }], [400, { ...pedido, room: '' }], [400, { ...pedido, room: 'a'.repeat(65) }],
    [400, { ...pedido, identity: '' }], [400, { ...pedido, identity: 5 }], [400, { ...pedido, name: 'n'.repeat(41) }],
    [400, { ...pedido, role: 'admin' }], [400, '{'], [400, 'null'], [400, '""'], [400, ''],
    [413, JSON.stringify({ ...pedido, extra: 'x'.repeat(5000) })],
  ];
  for (const [status, body] of cases) assert.equal((await post(body)).status, status, JSON.stringify(body)?.slice(0, 60));
});

test('sem configuração, não entrega token nem diz o que falta', async () => {
  const original = console.error;
  console.error = () => {};
  try {
    const { status, body } = await post(pedido, { vars: { ...env, ACCESS_CODE: '' } });
    assert.equal(status, 503);
    assert.ok(!JSON.stringify(body).includes('ACCESS_CODE'));
  } finally { console.error = original; }
});

test('limita 30 pedidos por minuto por endereço', async () => {
  const tooMany = app.createLimiter();
  const now = Date.now();
  for (let i = 0; i < 30; i++) assert.equal(tooMany('1.1.1.1', now + i), false);
  assert.equal(tooMany('1.1.1.1', now + 40), true);
  assert.equal(tooMany('2.2.2.2', now + 40), false);
  assert.equal(tooMany('1.1.1.1', now + 60_001), false);
  assert.equal((await post(pedido, { limited: async () => true })).status, 429);
});

test('Cloudflare: usa os dois limites e entrega o token', async () => {
  const worker = (await import('../server/worker.js')).default;
  const ask = (vars) => worker.fetch(new Request('https://servidor/token', { method: 'POST', body: JSON.stringify(pedido) }), vars);
  const keys = [];
  const LIMITE = { limit: async ({ key }) => { keys.push(key); return { success: keys.length < 2 }; } };
  assert.equal((await ask({ ...env, LIMITE })).status, 200);
  assert.equal((await ask({ ...env, LIMITE })).status, 429);
  assert.equal((await ask(env)).status, 200); // sem o bloco ratelimits
});

test('Node: saúde, visualizador, token e corpo grande', async (t) => {
  const port = 20000 + Math.floor(Math.random() * 20000);
  const server = spawn(process.execPath, [join(__dirname, '../server/index.js')], { env: { ...process.env, ...env, PORT: String(port) } });
  after(() => server.kill());
  t.after(() => server.kill());
  await new Promise((resolve, reject) => { server.stdout.once('data', resolve); server.once('exit', reject); });
  const base = `http://127.0.0.1:${port}`;
  assert.deepEqual(await (await fetch(`${base}/health`)).json(), { ok: true });
  for (const [path, type] of [['/', 'text/html'], ['/mobile', 'text/html'], ['/mobile.css', 'text/css'], ['/mobile.js', 'text/javascript'], ['/contours.svg', 'image/svg'], ['/bricolage.woff2', 'font/woff2']]) {
    const response = await fetch(base + path);
    assert.equal(response.status, 200, path);
    assert.ok(response.headers.get('content-type').startsWith(type), path);
    assert.match(response.headers.get('content-security-policy'), /frame-ancestors 'none'/);
  }
  for (const path of ['/_headers', '/..%2findex.js', '/%2e%2e/.env', '/nada']) assert.equal((await fetch(base + path)).status, 404, path);
  const token = await fetch(`${base}/token`, { method: 'POST', body: JSON.stringify(pedido) });
  assert.equal(token.status, 200);
  open((await token.json()).token);
  const big = await fetch(`${base}/token`, { method: 'POST', body: 'x'.repeat(300_000) });
  assert.equal(big.status, 413);
});

test('Node: inventar o começo do x-forwarded-for não escapa do limite', async (t) => {
  const port = 20000 + Math.floor(Math.random() * 20000);
  const server = spawn(process.execPath, [join(__dirname, '../server/index.js')], { env: { ...process.env, ...env, PORT: String(port), TRUST_PROXY: '1' } });
  t.after(() => server.kill());
  await new Promise((resolve, reject) => { server.stdout.once('data', resolve); server.once('exit', reject); });
  const statuses = [];
  for (let i = 0; i < 31; i++) {
    const response = await fetch(`http://127.0.0.1:${port}/token`, {
      method: 'POST', headers: { 'x-forwarded-for': `1.2.3.${i}, 10.0.0.4` }, body: JSON.stringify(pedido),
    });
    statuses.push(response.status);
  }
  assert.deepEqual(statuses, [...Array(30).fill(200), 429]);
});
