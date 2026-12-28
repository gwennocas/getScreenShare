// Servidor de tokens do getScreenShare, o mesmo no Cloudflare Workers (worker.js)
// e no Node (index.js). Guarda a chave secreta do LiveKit e entrega tokens de
// sala para quem tiver o código de acesso.

const REQUIRED = ['LIVEKIT_URL', 'LIVEKIT_API_KEY', 'LIVEKIT_API_SECRET', 'ACCESS_CODE'];
const ROOM_RE = /^[\p{L}\p{N}_\- ]{1,64}$/u;
const MAX_BODY = 4096;
const TOKEN_SECONDS = 2 * 60 * 60;

/** Variáveis que ainda precisam ser definidas. */
export const missing = (env) => REQUIRED.filter((name) => !env[name]);

/** Limite simples: 30 pedidos por minuto por endereço, contados na memória. */
export function createLimiter(max = 30, period = 60_000) {
  const hits = new Map();
  return (ip, now = Date.now()) => {
    const recent = (hits.get(ip) || []).filter((time) => now - time < period);
    const limited = recent.length >= max;
    if (!limited) recent.push(now);
    hits.set(ip, recent);
    if (hits.size > 1000) {
      for (const [key, times] of hits) if (now - times.at(-1) >= period) hits.delete(key);
    }
    return limited;
  };
}

const json = (status, body) => new Response(JSON.stringify(body), {
  status,
  headers: { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'no-store' },
});

const refuse = (status, message) => Object.assign(new Error(message), { status });
const bytes = (text) => new TextEncoder().encode(text);
const base64url = (data) => btoa(String.fromCharCode(...new Uint8Array(data)))
  .replaceAll('+', '-').replaceAll('/', '_').replaceAll('=', '');

async function readJson(request) {
  const chunks = [];
  let size = 0;
  for (const reader = request.body?.getReader(); reader;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.length;
    if (size > MAX_BODY) throw refuse(413, 'Pedido grande demais.');
    chunks.push(value);
  }
  let body;
  try { body = JSON.parse(await new Blob(chunks).text()); } catch (_) { /* recusado abaixo */ }
  if (!body || typeof body !== 'object') throw refuse(400, 'JSON inválido.');
  return body;
}

/** Compara os resumos, sempre inteiros, para o tempo não revelar o código. */
async function sameCode(a, b) {
  const [x, y] = await Promise.all([a, b].map(async (code) => (
    new Uint8Array(await crypto.subtle.digest('SHA-256', bytes(String(code)))))));
  return x.reduce((diff, byte, i) => diff | (byte ^ y[i]), 0) === 0;
}

/** Token de acesso do LiveKit: um JWT assinado com HS256. */
async function signToken(env, { identity, name, video }) {
  const now = Math.floor(Date.now() / 1000);
  const claims = { iss: env.LIVEKIT_API_KEY, sub: identity, name, nbf: now, exp: now + TOKEN_SECONDS, video };
  const content = [{ alg: 'HS256', typ: 'JWT' }, claims]
    .map((part) => base64url(bytes(JSON.stringify(part)))).join('.');
  const key = await crypto.subtle.importKey(
    'raw', bytes(env.LIVEKIT_API_SECRET), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign'],
  );
  return `${content}.${base64url(await crypto.subtle.sign('HMAC', key, bytes(content)))}`;
}

async function createToken(request, env) {
  const { room, identity, name, accessCode, role = 'participant' } = await readJson(request);
  if (!await sameCode(accessCode || '', env.ACCESS_CODE)) throw refuse(401, 'Código de acesso incorreto.');
  if (role !== 'participant' && role !== 'viewer') throw refuse(400, 'Tipo de participante inválido.');
  if (typeof room !== 'string' || !ROOM_RE.test(room)) throw refuse(400, 'Nome de sala inválido.');
  if (typeof identity !== 'string' || identity.length < 1 || identity.length > 64) {
    throw refuse(400, 'Identidade inválida.');
  }
  if (name != null && (typeof name !== 'string' || name.length > 40)) throw refuse(400, 'Nome inválido.');
  const token = await signToken(env, {
    identity,
    name: name || identity,
    video: { roomJoin: true, room, canPublish: role !== 'viewer', canPublishData: true, canSubscribe: true },
  });
  return { token, url: env.LIVEKIT_URL };
}

/** Responde a um pedido. `limited()` diz se o endereço passou do limite. */
export async function handle(request, env, limited) {
  const route = `${request.method} ${new URL(request.url).pathname}`;
  if (route === 'GET /health') return json(200, { ok: true });
  // O visualizador para celular fica na raiz; /mobile é o endereço antigo.
  if (/^GET \/mobile\/?$/.test(route)) return new Response(null, { status: 302, headers: { location: '/' } });
  if (route !== 'POST /token') return json(404, { error: 'Não encontrado.' });

  if (missing(env).length) {
    console.error(`Faltam variáveis: ${missing(env).join(', ')}`);
    return json(503, { error: 'O servidor de tokens ainda não foi configurado.' });
  }
  if (await limited()) return json(429, { error: 'Muitas tentativas. Espere um minuto.' });
  try {
    return json(200, await createToken(request, env));
  } catch (err) {
    if (err.status) return json(err.status, { error: err.message });
    console.error('Erro ao gerar token:', err);
    return json(500, { error: 'Erro interno ao gerar o token.' });
  }
}
