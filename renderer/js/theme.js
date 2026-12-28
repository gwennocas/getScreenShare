// Estilos do app. Para criar outro: uma linha aqui e um bloco [data-theme="…"]
// em style.css. Este arquivo roda antes da página aparecer, para ela não piscar.
const THEMES = [
  { id: 'sistema', name: 'Seguir o sistema', note: 'Trilha clara ou escura' },
  { id: 'escuro', name: 'Trilha escura', note: 'Mapa à noite' },
  { id: 'claro', name: 'Trilha clara', note: 'Mapa de papel' },
  { id: 'catppuccin', name: 'Catppuccin', note: 'Mocha' },
  { id: 'gruvbox', name: 'Gruvbox', note: 'Retrô escuro' },
  { id: 'gruber', name: 'Gruber Darker', note: 'O Emacs do rexim' },
];
const systemIsLight = matchMedia('(prefers-color-scheme: light)');
let currentTheme = THEMES[0].id;

function applyTheme(id) {
  currentTheme = THEMES.some((theme) => theme.id === id) ? id : THEMES[0].id;
  const system = systemIsLight.matches ? 'claro' : 'escuro';
  document.documentElement.dataset.theme = currentTheme === 'sistema' ? system : currentTheme;
  document.dispatchEvent(new Event('themechange'));
}

function savedTheme() {
  // Mesma chave de settings.js, que ainda não foi carregado.
  try { return JSON.parse(localStorage.getItem('getscreenshare.settings.v1'))?.theme; } catch (_) { return undefined; }
}

/** Cores para o que o sistema desenha: fundo da janela, barra de título e menus. */
function themeColors() {
  const style = getComputedStyle(document.documentElement);
  const color = (name) => style.getPropertyValue(`--${name}`).trim();
  return {
    background: color('bg'),
    bar: color('bar') || color('panel'),
    surface: color('surface'),
    raised: color('raised'),
    line: color('line'),
    text: color('text'),
    accent: color('accent'),
    onAccent: color('on-accent'),
  };
}

systemIsLight.addEventListener('change', () => applyTheme(currentTheme));
applyTheme(savedTheme());

function themeSample(id) {
  const sample = document.createElement('span');
  sample.className = 'theme-sample';
  sample.dataset.theme = id;
  sample.innerHTML = '<span class="sample-side"><i></i><i></i><i></i></span><span class="sample-main"><b>Aa</b><u></u></span>';
  return sample;
}

/** Cartões de escolha; `onPick` recebe o identificador do estilo. */
function renderThemes(container, onPick) {
  container.replaceChildren(...THEMES.map(({ id, name, note }) => {
    const card = document.createElement('label');
    card.className = 'theme-card';
    const input = Object.assign(document.createElement('input'), { type: 'radio', name: 'theme', value: id, checked: id === currentTheme });
    input.addEventListener('change', () => onPick(id));
    const picture = document.createElement('span');
    picture.className = 'theme-picture';
    picture.setAttribute('aria-hidden', 'true');
    picture.append(...(id === 'sistema' ? ['claro', 'escuro'] : [id]).map(themeSample));
    const title = Object.assign(document.createElement('span'), { className: 'theme-name', textContent: name });
    const hint = Object.assign(document.createElement('span'), { className: 'hint', textContent: note });
    card.append(input, picture, title, hint);
    return card;
  }));
}

// Numeração do Emacs na entrada: a linha do campo em foco mostra o próprio
// número e as outras, a distância até ela.
function numberLobbyLines() {
  const lobby = document.getElementById('lobby');
  const gutter = document.getElementById('gutter');
  if (!lobby || !gutter || lobby.hidden || document.documentElement.dataset.theme !== 'gruber') return;
  const line = parseFloat(getComputedStyle(gutter).lineHeight) || 26;
  const top = gutter.getBoundingClientRect().top;
  const cursor = lobby.contains(document.activeElement) ? document.activeElement : document.getElementById('name');
  const box = cursor.getBoundingClientRect();
  const current = Math.max(0, Math.floor((box.top + box.height / 2 - top) / line));
  const count = Math.max(1, Math.floor(gutter.clientHeight / line));
  document.querySelector('.lobby-note').dataset.line = current + 1;
  gutter.replaceChildren(...Array.from({ length: count }, (_, i) => {
    const number = document.createElement('span');
    number.textContent = i === current ? i + 1 : Math.abs(i - current);
    if (i === current) number.className = 'current';
    return number;
  }));
}

document.addEventListener('DOMContentLoaded', () => {
  const lobby = document.getElementById('lobby');
  lobby.addEventListener('focusin', numberLobbyLines);
  document.addEventListener('themechange', () => requestAnimationFrame(numberLobbyLines));
  const resized = new ResizeObserver(numberLobbyLines);
  resized.observe(lobby);
  resized.observe(document.querySelector('.lobby-copy')); // um aviso de erro muda as linhas
  document.fonts?.ready.then(numberLobbyLines);
});
