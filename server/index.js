// Servidor de tokens do getScreenShare.
// Guarda a chave secreta do LiveKit e entrega tokens de sala para quem tiver o código de acesso.
require('dotenv').config({ quiet: true });
const http = require('http');
const crypto = require('crypto');
const fs = require('fs');
const path = require('path');
const { AccessToken } = require('livekit-server-sdk');

const { LIVEKIT_URL, LIVEKIT_API_KEY, LIVEKIT_API_SECRET, ACCESS_CODE } = process.env;
const PORT = Number(process.env.PORT) || 8787;
// Quantos proxies confiáveis ficam na frente do servidor (0 = nenhum).
// Cada proxy acrescenta um endereço no FIM do x-forwarded-for; o começo pode ser inventado pelo cliente.
const TRUST_PROXY = Math.max(0, parseInt(process.env.TRUST_PROXY, 10) || 0);

if (!LIVEKIT_URL || !LIVEKIT_API_KEY || !LIVEKIT_API_SECRET) {
  console.error('Faltam LIVEKIT_URL, LIVEKIT_API_KEY e LIVEKIT_API_SECRET. Veja o arquivo .env.example.');
  process.exit(1);
}
if (!ACCESS_CODE) {
  console.error('Falta ACCESS_CODE. Defina um código de acesso antes de publicar o servidor.');
  process.exit(1);
}

const ROOM_RE = /^[\p{L}\p{N}_\- ]{1,64}$/u;
const MOBILE_FILES = new Map([
  ['/', ['index.html', 'text/html; charset=utf-8']],
  ['/mobile', ['index.html', 'text/html; charset=utf-8']],
  ['/mobile/', ['index.html', 'text/html; charset=utf-8']],
  ['/mobile.css', ['mobile.css', 'text/css; charset=utf-8']],
  ['/mobile.js', ['mobile.js', 'text/javascript; charset=utf-8']],
]);

// Limite simples: 30 pedidos por minuto por endereço.
const hits = new Map();
function limited(ip) {
  const now = Date.now();
  const recent = (hits.get(ip) || []).filter((t) => now - t < 60_000);
  recent.push(now);
  hits.set(ip, recent);
  return recent.length > 30;
}
setInterval(() => {
  const now = Date.now();
  for (const [ip, list] of hits) {
    if (!list.some((t) => now - t < 60_000)) hits.delete(ip);
  }
}, 60_000).unref();

function clientIp(req) {
  const socketIp = req.socket.remoteAddress || 'desconhecido';
  if (!TRUST_PROXY) return socketIp;
  const list = String(req.headers['x-forwarded-for'] || '').split(',').map((s) => s.trim()).filter(Boolean);
  // Conta TRUST_PROXY endereços a partir do fim: esse é o que o proxy mais externo viu.
  return list.length >= TRUST_PROXY ? list[list.length - TRUST_PROXY] : socketIp;
}

function sameCode(a, b) {
  const ha = crypto.createHash('sha256').update(String(a)).digest();
  const hb = crypto.createHash('sha256').update(String(b)).digest();
  return crypto.timingSafeEqual(ha, hb);
}

function send(res, status, body) {
  const data = JSON.stringify(body);
  res.writeHead(status, { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'no-store' });
  res.end(data);
}

function readJson(req, limit = 4096) {
  return new Promise((resolve, reject) => {
    let size = 0;
    let tooBig = false;
    const chunks = [];
    req.on('data', (c) => {
      if (tooBig) return;
      size += c.length;
      if (size > limit) {
        tooBig = true;
        chunks.length = 0;
        reject(Object.assign(new Error('Pedido grande demais.'), { status: 413 }));
        return;
      }
      chunks.push(c);
    });
    req.on('end', () => {
      try {
        resolve(JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}'));
      } catch (_) {
        reject(Object.assign(new Error('JSON inválido.'), { status: 400 }));
      }
    });
    req.on('error', reject);
  });
}

const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, 'http://localhost');
  const ip = clientIp(req);

  if (req.method === 'GET' && MOBILE_FILES.has(url.pathname)) {
    const [file, contentType] = MOBILE_FILES.get(url.pathname);
    try {
      const body = fs.readFileSync(path.join(__dirname, 'mobile', file));
      res.writeHead(200, {
        'content-type': contentType,
        'cache-control': file === 'index.html' ? 'no-cache' : 'public, max-age=300',
        'content-security-policy': "default-src 'self'; script-src 'self' https://cdn.jsdelivr.net; style-src 'self'; img-src 'self' data: blob:; media-src 'self' blob: mediastream:; connect-src 'self' https: wss:; worker-src 'self' blob:; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
        'referrer-policy': 'strict-origin-when-cross-origin',
        'x-content-type-options': 'nosniff',
      });
      return res.end(body);
    } catch (err) {
      console.error('Não foi possível abrir o visualizador mobile:', err);
      return send(res, 500, { error: 'Visualizador mobile indisponível.' });
    }
  }

  if (req.method === 'GET' && url.pathname === '/health') return send(res, 200, { ok: true });

  if (req.method === 'POST' && url.pathname === '/token') {
    if (limited(ip)) return send(res, 429, { error: 'Muitas tentativas. Espere um minuto.' });
    try {
      const { room, identity, name, accessCode, role = 'participant' } = await readJson(req);

      if (!sameCode(accessCode || '', ACCESS_CODE)) {
        return send(res, 401, { error: 'Código de acesso incorreto.' });
      }
      if (role !== 'participant' && role !== 'viewer') {
        return send(res, 400, { error: 'Tipo de participante inválido.' });
      }
      if (typeof room !== 'string' || !ROOM_RE.test(room)) {
        return send(res, 400, { error: 'Nome de sala inválido.' });
      }
      if (typeof identity !== 'string' || identity.length < 1 || identity.length > 64) {
        return send(res, 400, { error: 'Identidade inválida.' });
      }
      if (name != null && (typeof name !== 'string' || name.length > 40)) {
        return send(res, 400, { error: 'Nome inválido.' });
      }

      const at = new AccessToken(LIVEKIT_API_KEY, LIVEKIT_API_SECRET, {
        identity,
        name: name || identity,
        ttl: '2h',
      });
      at.addGrant({
        roomJoin: true,
        room,
        canPublish: role !== 'viewer',
        canPublishData: true,
        canSubscribe: true,
      });
      return send(res, 200, { token: await at.toJwt(), url: LIVEKIT_URL });
    } catch (err) {
      if (err.status === 413) {
        // responde e só então fecha a conexão, para não receber o resto do corpo
        res.setHeader('connection', 'close');
        res.on('finish', () => req.destroy());
      }
      if (err.status) return send(res, err.status, { error: err.message });
      console.error('Erro ao gerar token:', err);
      return send(res, 500, { error: 'Erro interno ao gerar o token.' });
    }
  }

  return send(res, 404, { error: 'Não encontrado.' });
});

server.listen(PORT, () => console.log(`Servidor de tokens ouvindo na porta ${PORT}`));
