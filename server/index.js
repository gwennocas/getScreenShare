// Entrada para o Node: no seu computador, no Render ou em outra hospedagem.
import { existsSync, readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { Readable } from 'node:stream';
import { createLimiter, handle, missing } from './app.js';

const here = (name) => new URL(name, import.meta.url);
if (existsSync(here('.env'))) process.loadEnvFile(here('.env'));

const { env } = process;
const port = Number(env.PORT) || 8787;
const tooMany = createLimiter();

if (missing(env).length) {
  console.error(`Faltam variáveis: ${missing(env).join(', ')}. Veja o arquivo .env.example.`);
  process.exit(1);
}

// Os mesmos arquivos e cabeçalhos que a Cloudflare serve no worker.js.
const TYPES = {
  html: 'text/html; charset=utf-8',
  css: 'text/css; charset=utf-8',
  js: 'text/javascript; charset=utf-8',
  svg: 'image/svg+xml',
  woff2: 'font/woff2',
};
const pageHeaders = Object.fromEntries([...readFileSync(here('mobile/_headers'), 'utf8')
  .matchAll(/^\s+([\w-]+):\s*(.+)$/gm)].map(([, name, value]) => [name, value]));

function page(path) {
  const name = path === '/' ? 'index.html' : path.slice(1);
  const type = TYPES[name.split('.').pop()];
  if (!/^[\w-]+\.\w+$/.test(name) || !type || !existsSync(here(`mobile/${name}`))) return null;
  const cache = name === 'index.html' ? 'no-cache' : 'public, max-age=300';
  return new Response(readFileSync(here(`mobile/${name}`)), {
    headers: { ...pageHeaders, 'content-type': type, 'cache-control': cache },
  });
}

async function answer(req) {
  const url = new URL(req.url, 'http://localhost');
  const hasBody = req.method !== 'GET' && req.method !== 'HEAD';
  // TRUST_PROXY = número de proxies. Cada um acrescenta um endereço no FIM; o começo o cliente inventa.
  const proxies = Math.max(0, parseInt(env.TRUST_PROXY, 10) || 0);
  const list = String(req.headers['x-forwarded-for'] || '').split(',').map((s) => s.trim()).filter(Boolean);
  const ip = (proxies && list.at(-proxies)) || req.socket.remoteAddress || 'desconhecido';
  const file = hasBody ? null : page(url.pathname);
  if (file) return file;
  const body = hasBody ? Readable.toWeb(req) : undefined;
  return handle(new Request(url, { method: req.method, body, duplex: 'half' }), env, () => tooMany(ip));
}

createServer(async (req, res) => {
  const response = await answer(req).catch(() => new Response(null, { status: 400 }));
  // Quem mandou um corpo grande demais recebe a resposta e a conexão termina ali.
  if (!req.complete) {
    response.headers.set('connection', 'close');
    res.on('finish', () => req.destroy());
  }
  res.writeHead(response.status, Object.fromEntries(response.headers));
  res.end(Buffer.from(await response.arrayBuffer()));
}).listen(port, () => console.log(`Servidor de tokens ouvindo na porta ${port}`));
