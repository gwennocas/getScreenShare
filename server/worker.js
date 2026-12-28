// Entrada para o Cloudflare Workers. O visualizador de celular (mobile/) é
// servido direto pela Cloudflare; aqui só chega o que não é arquivo.
import { createLimiter, handle } from './app.js';

const tooMany = createLimiter();

export default {
  fetch(request, env) {
    const ip = request.headers.get('cf-connecting-ip') || 'desconhecido';
    // O da memória vale para esta cópia do Worker; o da Cloudflare, para a região.
    return handle(request, env, async () => tooMany(ip)
      || (env.LIMITE ? !(await env.LIMITE.limit({ key: ip })).success : false));
  },
};
