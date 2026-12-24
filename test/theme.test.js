const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { join } = require('node:path');

const read = (name) => readFileSync(join(__dirname, '../renderer', name), 'utf8');

function load({ saved, light = false } = {}) {
  const media = { matches: light, addEventListener(_event, handler) { this.changed = handler; } };
  const html = { dataset: {} };
  const context = {
    matchMedia: () => media,
    localStorage: { getItem: () => saved ?? null },
    document: { documentElement: html, dispatchEvent() {}, addEventListener() {} },
    Event: class {},
  };
  runInNewContext(`${read('js/theme.js')}\nglobalThis.themes = THEMES; globalThis.apply = applyTheme;`, context);
  return { media, html, themes: context.themes, apply: context.apply };
}

/** Variáveis que cada estilo define em style.css. */
function variables() {
  const blocks = read('style.css').matchAll(/^((?:\[data-theme="\w+"\](?:, )?)+) \{([^}]*)\}/gm);
  const themes = {};
  for (const [, selector, body] of blocks) {
    for (const [, id] of selector.matchAll(/"(\w+)"/g)) {
      themes[id] ??= new Set();
      for (const [, name] of body.matchAll(/--([\w-]+):/g)) themes[id].add(name);
    }
  }
  return themes;
}

test('todo estilo da lista define as mesmas variáveis', () => {
  const css = variables();
  const listed = load().themes.map((theme) => theme.id).filter((id) => id !== 'sistema');
  assert.deepEqual(Object.keys(css).sort(), [...listed].sort());
  const required = [...css.escuro].sort();
  assert.ok(required.length > 20);
  for (const id of listed) {
    assert.deepEqual(required.filter((name) => !css[id].has(name)), [], `faltam variáveis em ${id}`);
  }
});

test('o estilo salvo vale antes de a página aparecer', () => {
  assert.equal(load({ saved: '{"theme":"gruber"}' }).html.dataset.theme, 'gruber');
});

test('sem escolha válida, segue o sistema e muda com ele', () => {
  for (const saved of [undefined, '{"theme":"material"}', 'lixo']) {
    const { html, media } = load({ saved, light: true });
    assert.equal(html.dataset.theme, 'claro');
    media.matches = false;
    media.changed();
    assert.equal(html.dataset.theme, 'escuro');
  }
});

test('um estilo escolhido não muda com o sistema', () => {
  const { html, media, apply } = load();
  apply('claro');
  media.changed();
  assert.equal(html.dataset.theme, 'claro');
});
