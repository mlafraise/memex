// Shared harness of the end-to-end suites: a tiny sequential test runner
// and helpers around Playwright. Each suite is a plain Node script.
'use strict';
const http = require('http');
const fs = require('fs');
const path = require('path');

const LANG = process.env.UI_LANG || 'en';
const WORK = process.env.WORK || require('os').tmpdir();
const SHOTS = path.join(__dirname, 'screenshots');
const PASSWORD = 'correct horse battery';

// Texts of menu entries, per language.
const M = {
  en: { newNote: 'New note', newFolder: 'New folder', upload: 'Upload files', rename: 'Rename', moveTo: 'Move to…', del: 'Delete', share: 'Share…', signOut: 'Sign out', history: 'History', searchHere: 'Search in this folder' },
  fr: { newNote: 'Nouvelle note', newFolder: 'Nouveau dossier', upload: 'Importer des fichiers', rename: 'Renommer', moveTo: 'Déplacer vers…', del: 'Supprimer', share: 'Partager…', signOut: 'Se déconnecter', history: 'Historique', searchHere: 'Rechercher dans ce dossier' },
}[LANG];

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const enc = (p) => p.split('/').map(encodeURIComponent).join('/');
function assert(cond, message) { if (!cond) throw new Error('assertion failed: ' + message); }
async function eventually(fn, message, timeout = 8000) {
  const end = Date.now() + timeout;
  let last;
  for (;;) {
    try { const v = await fn(); if (v) return v; last = v; } catch (e) { last = e; }
    if (Date.now() > end) throw new Error(`timed out: ${message} (last: ${last})`);
    await sleep(100);
  }
}
function listen(handler) {
  return new Promise((resolve) => {
    const server = http.createServer(handler);
    server.listen(0, '127.0.0.1', () => resolve({ server, port: server.address().port }));
  });
}

// One suite: its tests run in order and stop at the first failure (later
// tests depend on what earlier ones created).
function suite(label, base) {
  const results = [];
  const pages = [];
  const consoleErrors = [];
  let failed = false;

  async function test(name, fn) {
    if (failed) { results.push({ name, status: 'skipped' }); return; }
    const started = Date.now();
    try {
      await fn();
      results.push({ name, status: 'passed' });
      console.log(`  ok   ${name} (${Date.now() - started} ms)`);
    } catch (e) {
      failed = true;
      results.push({ name, status: 'failed' });
      console.log(`  FAIL ${name}\n       ${String(e && e.stack || e).split('\n').slice(0, 6).join('\n       ')}`);
      fs.mkdirSync(SHOTS, { recursive: true });
      for (const [i, p] of pages.entries()) {
        try { await p.screenshot({ path: path.join(SHOTS, `_failure-${label}-${LANG}-${i}.png`) }); } catch (_) {}
      }
    }
  }
  // A part of a suite that needs a backend which is not there: say so, visibly.
  function skip(name, reason) {
    results.push({ name, status: 'not-run' });
    console.log(`  skip ${name} — skipped: ${reason}`);
  }
  function watch(page, tag) {
    pages.push(page);
    page.on('console', (m) => {
      if (m.type() !== 'error') return;
      const text = m.text();
      // The browser logs failed requests itself; expected ones are asserted on in the tests.
      if (/Failed to load resource/.test(text)) return;
      consoleErrors.push(`[${tag}] ${text}`);
    });
    page.on('pageerror', (e) => consoleErrors.push(`[${tag}] pageerror: ${e.message}`));
    page.on('dialog', (d) => { page.__dialogs = (page.__dialogs || 0) + 1; if (page.__accept) d.accept(); else d.dismiss(); });
  }
  function unwatch(page) {
    const i = pages.indexOf(page);
    if (i >= 0) pages.splice(i, 1);
  }
  async function newContext(browser, opts = {}) {
    return browser.newContext({
      viewport: { width: 1440, height: 900 }, colorScheme: 'dark', locale: LANG === 'fr' ? 'fr-FR' : 'en-US', ...opts,
    });
  }
  // REST helper bound to the cookies of a browser context; `root` defaults to the suite's server.
  function api(ctx, root = base) {
    const headers = { origin: root };
    const check = async (r) => {
      if (!r.ok()) throw new Error(`${r.url()} -> ${r.status()} ${await r.text()}`);
      const text = await r.text();
      try { return JSON.parse(text); } catch (_) { return text; }
    };
    return {
      get: async (p) => check(await ctx.request.get(root + '/api/v1' + p)),
      raw: async (p) => ctx.request.get(root + '/api/v1' + p),
      post: async (p, data) => check(await ctx.request.post(root + '/api/v1' + p, { data, headers })),
      put: async (p, data) => check(await ctx.request.put(root + '/api/v1' + p, { data, headers })),
      patch: async (p, data) => check(await ctx.request.patch(root + '/api/v1' + p, { data, headers })),
      del: async (p) => check(await ctx.request.delete(root + '/api/v1' + p, { headers })),
      write: async (slug, file, body, query = '') =>
        check(await ctx.request.put(`${root}/api/v1/brains/${slug}/files/${enc(file)}${query}`, {
          data: body, headers: { ...headers, 'content-type': 'application/octet-stream' },
        })),
      read: async (slug, file) => (await ctx.request.get(`${root}/api/v1/brains/${slug}/files/${enc(file)}`)).text(),
    };
  }
  const row = (page, p) => page.locator(`.tree [data-path="${p}"]`);
  const menuItem = async (page, text) => page.locator('.menu .menu-item', { hasText: text });
  async function contextMenu(page, p, text) {
    await row(page, p).click({ button: 'right' });
    await (await menuItem(page, text)).click();
  }
  async function saved(page) {
    await eventually(async () => (await page.locator('.dirty-dot').count()) === 0 && (await page.locator('.save-state').innerText()).trim() === '', 'note saved');
  }
  // Puts the open note in editing or reading mode, whatever the remembered preference.
  async function mode(page, wanted) {
    const button = page.locator('[data-action=toggle-edit]');
    await button.waitFor();
    const editing = (await button.getAttribute('aria-pressed')) === 'true';
    if (editing !== (wanted === 'edit')) await button.click();
    await page.locator(wanted === 'edit' ? '.cm-content' : '.md').waitFor({ state: 'attached' });
  }
  async function shot(page, name) {
    fs.mkdirSync(SHOTS, { recursive: true });
    await page.screenshot({ path: path.join(SHOTS, `${name}-${LANG}.png`) });
  }
  // Prints the summary line and returns the exit code.
  function finish() {
    const passed = results.filter((r) => r.status === 'passed').length;
    const notRun = results.filter((r) => r.status === 'not-run').length;
    const bad = results.filter((r) => r.status === 'failed' || r.status === 'skipped');
    const ran = results.length - notRun;
    console.log(`\n${label} ${LANG}: ${passed}/${ran} passed` + (notRun ? `, ${notRun} not run (backend not available)` : '')
      + (bad.length ? ` — ${bad.map((r) => `${r.name} [${r.status}]`).join('; ')}` : ''));
    return bad.length ? 1 : 0;
  }
  return { test, skip, watch, unwatch, newContext, api, row, menuItem, contextMenu, saved, mode, shot, finish, pages, consoleErrors, results };
}

module.exports = { suite, assert, eventually, sleep, enc, listen, LANG, WORK, SHOTS, PASSWORD, M };
