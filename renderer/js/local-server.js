// Servidor local (experimental): a sala roda no computador de quem convida. Só o
// app Tauri sabe ligá-lo, mas qualquer um entra pelo convite.

/** Um link só: no navegador abre o visualizador, no aplicativo é colado. */
function inviteLink(serverUrl, accessCode, room) {
  // Depois do # nada vai para o servidor nem para o registro dele.
  return `${serverUrl}/#${new URLSearchParams({ ...(room && { sala: room }), codigo: accessCode })}`;
}

function readInvite(text) {
  let url;
  try { url = new URL(String(text).trim()); } catch (_) { return null; }
  const invite = new URLSearchParams(url.hash.slice(1));
  if (!/^https?:$/.test(url.protocol) || !invite.get('codigo')) return null;
  return {
    serverUrl: url.origin + url.pathname.replace(/\/+$/, ''),
    accessCode: invite.get('codigo'),
    room: invite.get('sala') || '',
  };
}

/** Endereço da Tailscale: 100.64.0.0/10 ou nome *.ts.net. */
function isTailscaleUrl(serverUrl) {
  return /^https?:\/\/(100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.\d+\.\d+|[^/:]+\.ts\.net)([:/]|$)/.test(serverUrl);
}

// O que dizer a quem convida, conforme o estado da Tailscale.
const TAILSCALE = {
  missing: ['Para amigos fora da sua rede, instale o Tailscale e entre com sua conta (pode ser a do Google).', 'Instalar o Tailscale'],
  off: ['O Tailscale está instalado, mas desconectado. Abra-o e entre na sua conta para convidar quem está longe.', ''],
  on: ['Amigo de fora da sua rede: ele instala o Tailscale, e você compartilha este computador com ele em "Share".', 'Compartilhar este computador'],
};

/** Liga as peças da tela ao servidor. `getRoom` diz a sala que vai no convite. */
function createLocalServer({ api, els, getSettings, saveSettings, getRoom, copy }) {
  let info = null;
  let attempt = 0;

  const isOn = () => !!api && getSettings().localServer;
  const say = (text, kind = '') => {
    els.status.textContent = text;
    els.status.className = `hint ${kind}`.trim();
  };

  function render() {
    els.option.hidden = !api;
    els.toggle.checked = isOn();
    els.panel.hidden = !isOn();
    els.hosted.hidden = isOn();
    els.ready.hidden = !info;
    if (!info) return;
    els.code.value = info.code;
    els.port.textContent = new URL(info.url).port;
    els.network.replaceChildren(...info.networks.map(({ label, ip, url }) => (
      Object.assign(document.createElement('option'), { value: url, textContent: `${label} · ${ip}` }))));
    const chosen = info.networks.find(({ label }) => label === getSettings().localServerNetwork);
    if (chosen) els.network.value = chosen.url;
    els.network.closest('label').hidden = info.networks.length < 2;
    els.copy.disabled = !info.networks.length;
    els.firewall.hidden = info.firewall !== false;
    if (info.firewall === false) say('O Windows ainda não deixa outras pessoas entrarem. Clique em "Liberar no firewall".', 'error');
    else if (info.networks.length) say('Pronto. Este computador é o servidor enquanto o aplicativo estiver aberto.', 'ok');
    else say('Este computador não está em nenhuma rede. A sala só funciona aqui.', 'error');
  }

  async function showTailscale() {
    if (!api.tailscale) return;
    const state = await api.tailscale();
    const [text, label] = TAILSCALE[state];
    els.tailscale.textContent = text;
    els.tailscaleOpen.textContent = label;
    els.tailscaleOpen.hidden = !label;
    els.tailscaleOpen.onclick = () => api.openTailscale(state === 'on');
  }

  /** Liga, ou só atualiza os endereços. `ask` deixa pedir a permissão do firewall. */
  async function start(ask = false) {
    const mine = ++attempt;
    if (!info) say('Ligando…');
    render();
    try {
      const started = await api.start(ask);
      if (mine === attempt && isOn()) { info = started; render(); await showTailscale(); }
      return started;
    } catch (err) {
      if (mine === attempt) { info = null; render(); say(String(err?.message || err), 'error'); }
      throw err;
    }
  }

  async function turn(on) {
    saveSettings({ localServer: on });
    info = null;
    if (on) return void await start(true).catch(() => {});
    attempt++;
    render();
    await api.stop();
  }

  if (api) {
    api.onProgress((percent) => {
      if (isOn() && !info) say(`Baixando o LiveKit, só desta vez: ${percent}%`);
    });
    els.toggle.addEventListener('change', () => turn(els.toggle.checked).catch(() => {}));
    els.network.addEventListener('change', () => {
      const { label } = info.networks.find(({ url }) => url === els.network.value);
      saveSettings({ localServerNetwork: label });
    });
    els.copy.addEventListener('click', () => copy(invite()));
    els.firewall.addEventListener('click', () => start(true).catch(() => {}));
  }

  const invite = () => (isOn() && els.network.value
    ? inviteLink(els.network.value, info.code, getRoom()) : null);

  return {
    render,
    invite,
    turnOff: async () => { if (isOn()) await turn(false); },
    /** Confere a rede de agora; a pessoa pode ter trocado de Wi-Fi. */
    refresh: () => (isOn() ? start().catch(() => {}) : render()),
    /** De onde vem o token: deste computador ou do servidor configurado. */
    async address() {
      if (!isOn()) {
        const { serverUrl, accessCode } = getSettings();
        return { serverUrl, accessCode };
      }
      const { url, code } = await start();
      return { serverUrl: url, accessCode: code };
    },
  };
}
