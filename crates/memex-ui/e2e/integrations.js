// End-to-end suite of the integration features: an API key made in the
// settings, an account invited and signed in through that key, and Memex
// shown in a frame of another site in embedded mode.
//
// Started by run.sh against a server of its own (BASE, SETUP_KEY, WORK)
// whose configuration sets `api_keys`, `login_links` and `frame_ancestors`
// to http://localhost:PARENT_PORT. The server itself is reached at
// 127.0.0.1, so the framing page is on another site, as in real use.
'use strict';
const { chromium } = require('playwright');
const { suite, assert, eventually, enc, listen, LANG, PASSWORD } = require('./lib');
const http = require('http');

const BASE = process.env.BASE;
const KEY = process.env.SETUP_KEY;
const PARENT_PORT = Number(process.env.PARENT_PORT);
const PARENT = `http://localhost:${PARENT_PORT}`;
const SLUG = 'portal';
const NOTE = 'Customers/acme/welcome.md';
const OTHER = 'Customers/acme/second.md';
const HIDDEN = 'Internal/pricing.md';
const T = {
  en: { create: 'Create key', revoke: 'Revoke', cont: 'Continue' },
  fr: { create: 'Créer la clé', revoke: 'Révoquer', cont: 'Continuer' },
}[LANG];

// The application that embeds Memex: one page with a frame, which keeps
// every message it receives together with the origin it came from.
function parentPage(src) {
  return `<!doctype html><meta charset="utf-8"><title>Portal</title>
<script>window.msgs = []; addEventListener('message', (e) => window.msgs.push({ origin: e.origin, data: e.data }));</script>
<iframe id="memex" src="${src}" style="width:1200px;height:800px;border:0"></iframe>`;
}
function serveParent(port, getSrc) {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
      res.end(parentPage(getSrc()));
    });
    server.listen(port, '127.0.0.1', () => resolve(server));
  });
}
async function withKey(key, method, path, body) {
  const res = await fetch(`${BASE}/api/v1${path}`, {
    method,
    headers: { authorization: `Bearer ${key}`, 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await res.text();
  let json = null;
  try { json = JSON.parse(text); } catch (_) {}
  return { status: res.status, json, text };
}

(async () => {
  const browser = await chromium.launch();
  const { test, watch, newContext, row, saved, mode, shot, finish, consoleErrors } = suite('integrations', BASE);
  console.log(`== integrations suite on ${BASE}, framed by ${PARENT} ==`);
  const ctx = await newContext(browser);
  const page = await ctx.newPage();
  watch(page, 'admin');
  await page.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
  await page.goto(`${BASE}/login`);
  // With `frame_ancestors` set the session cookie is `Secure; Partitioned`:
  // the browser keeps it for a loopback address, a bare HTTP client does
  // not. The suite therefore speaks to the API from the signed-in page.
  const call = (method, path, body, raw) => page.evaluate(async ([method, path, body, raw]) => {
    const res = await fetch('/api/v1' + path, {
      method,
      headers: body === null ? {} : { 'content-type': raw ? 'application/octet-stream' : 'application/json' },
      body: body === null ? undefined : raw ? body : JSON.stringify(body),
    });
    const text = await res.text();
    if (!res.ok) throw new Error(`${method} ${path} -> ${res.status} ${text}`);
    try { return JSON.parse(text); } catch (_) { return text; }
  }, [method, path, body === undefined ? null : body, !!raw]);
  const A = {
    get: (p) => call('GET', p),
    post: (p, data) => call('POST', p, data),
    write: (slug, file, body) => call('PUT', `/brains/${slug}/files/${enc(file)}`, body, true),
    read: async (slug, file) => String(await call('GET', `/brains/${slug}/files/${enc(file)}`)),
  };
  await A.post('/auth/bootstrap', { key: KEY, email: 'admin.integrations@example.org', name: 'Admin', password: PASSWORD });
  const brain = (await A.post('/brains', { name: 'Portal' })).brain;
  await A.write(SLUG, NOTE, '# Welcome\n\nHello Acme.\n');
  await A.write(SLUG, OTHER, '# Second\n\nMore for Acme.\n');
  await A.write(SLUG, HIDDEN, '# Pricing\n\nNot for customers.\n');

  let apiKey = '';
  let link = '';
  const src = { url: 'about:blank' };
  const parent = await serveParent(PARENT_PORT, () => src.url);
  const stranger = await listen((req, res) => {
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(parentPage(`${BASE}/b/${SLUG}?embed=1`));
  });

  await test('an API key is made in the settings, shown once, and revoked there', async () => {
    await page.goto(`${BASE}/settings/api-keys`);
    const form = page.locator('form[data-form=api-key]');
    await form.waitFor();
    await page.locator('[data-empty=api-keys]').waitFor();
    await form.locator('input[name=api-key-name]').fill('Portal');
    for (const scope of ['notes:write', 'invitations:create', 'login-links:create']) {
      await form.locator(`input[name=scope][value="${scope}"]`).check();
    }
    await form.locator('input[name=grant-path]').fill('Customers');
    await form.locator('select[name=grant-level]').selectOption('editor');
    await form.locator('[data-action=add-grant]').click();
    await form.locator('button[type=submit]', { hasText: T.create }).click();
    const made = page.locator('[data-state=api-key-made] input');
    await made.waitFor();
    apiKey = await made.inputValue();
    assert(/^mx_[A-Za-z0-9_-]{43}$/.test(apiKey), `a key with its prefix: ${apiKey}`);
    await page.locator('[data-api-key="Portal"]').waitFor();
    await shot(page, 'api-keys');
    // The list never holds it, and after a reload neither does the page.
    assert(!JSON.stringify(await A.get('/api-keys')).includes(apiKey.slice(3)), 'the list has no secret');
    await page.reload();
    await page.locator('[data-api-key="Portal"]').waitFor();
    assert(!(await page.content()).includes(apiKey.slice(3)), 'the key is shown once');

    // A second key, revoked from the page: refused at once.
    await form.locator('input[name=api-key-name]').fill('Throwaway');
    await form.locator('button[type=submit]', { hasText: T.create }).click();
    await made.waitFor();
    const throwaway = await made.inputValue();
    assert((await withKey(throwaway, 'GET', '/brains')).status === 200, 'the new key works');
    page.__accept = true;
    await page.locator('[data-api-key="Throwaway"] button', { hasText: T.revoke }).click();
    await eventually(async () => (await page.locator('[data-api-key="Throwaway"]').count()) === 0, 'the key left the list');
    page.__accept = false;
    assert((await withKey(throwaway, 'GET', '/brains')).status === 401, 'a revoked key is refused');
  });

  await test('the key reads and writes its folder only, invites a customer and makes their login link', async () => {
    assert((await withKey(apiKey, 'GET', `/brains/${SLUG}/files/${enc(NOTE)}`)).status === 200, 'reads its folder');
    assert((await withKey(apiKey, 'GET', `/brains/${SLUG}/files/${enc(HIDDEN)}`)).status === 404, 'nothing outside');
    assert((await withKey(apiKey, 'POST', '/brains', { name: 'X' })).status === 403, 'creates no brain');
    const inv = await withKey(apiKey, 'POST', '/invitations', {
      role: 'guest', grants: [{ brain_id: brain.id, path: 'Customers/acme', level: 'editor' }],
    });
    assert(inv.status === 200, `invitation: ${inv.text}`);
    const token = inv.json.url.split('/').pop();
    const res = await fetch(`${BASE}/api/v1/invite/${token}`, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ email: 'acme@example.org', name: 'Acme', password: PASSWORD, locale: LANG }),
    });
    assert(res.status === 200, 'the customer accepted');
    // Not for the administrator who made the key: only for whom it invited.
    const own = await withKey(apiKey, 'POST', '/login-links', { user: 'admin.integrations@example.org' });
    assert(own.status === 403 && own.json.error.code === 'error-login-link-private', `own account: ${own.text}`);
    const evil = await withKey(apiKey, 'POST', '/login-links', { user: 'acme@example.org', redirect: '//evil.example' });
    assert(evil.status === 400, 'no redirect to another site');
    const made = await withKey(apiKey, 'POST', '/login-links', {
      user: 'acme@example.org', redirect: `/b/${SLUG}/${enc(NOTE)}?embed=1`,
    });
    assert(made.status === 200, `login link: ${made.text}`);
    link = made.json.url;
    assert(link.startsWith(`${BASE}/login-link/`), link);
  });

  // The customer's browser: it has never been to Memex and holds no cookie.
  const visitor = await newContext(browser);
  const portal = await visitor.newPage();
  watch(portal, 'portal');
  await portal.addInitScript((l) => { try { localStorage.setItem('memex.lang', l); } catch (_) {} }, LANG);
  const frame = () => portal.frames().find((f) => f !== portal.mainFrame());
  const messages = (type) => portal.evaluate((t) => window.msgs.filter((m) => m.data && m.data.type === t), type);

  await test('the link signs the customer in inside the frame, in embedded mode', async () => {
    src.url = link;
    await portal.goto(PARENT);
    await eventually(() => frame() && frame().url().includes(`/b/${SLUG}/`), 'the frame reached the note');
    const f = frame();
    await row(f, NOTE).waitFor();
    assert(f.url().endsWith('?embed=1'), f.url());
    // Memex's own navigation is gone; the tree of the folder and the note stay.
    assert(!(await f.locator('nav.activity').isVisible()), 'the activity bar is hidden');
    assert(await f.locator('.brain-switch').isDisabled(), 'the brain switcher is off');
    assert((await row(f, OTHER).count()) === 1, 'the tree of the folder is there');
    assert((await row(f, HIDDEN).count()) === 0, 'and holds only what the account may see');
    await f.locator('.md', { hasText: 'Hello Acme.' }).waitFor();
    await shot(portal, 'embedded');
    // The link is spent.
    const again = await fetch(link, { method: 'POST', headers: { origin: BASE }, redirect: 'manual' });
    assert(again.status === 404, `a second use: ${again.status}`);
  });

  await test('the framing page is told which note is open and when it is saved, never its content', async () => {
    const opened = await eventually(async () => { const m = await messages('note:open'); return m.length && m; }, 'note:open');
    assert(opened[0].origin === BASE, `sent by Memex: ${opened[0].origin}`);
    assert(JSON.stringify(opened[0].data) === JSON.stringify({ source: 'memex', type: 'note:open', brain: SLUG, path: NOTE }), JSON.stringify(opened[0].data));
    const f = frame();
    await mode(f, 'edit');
    await f.locator('.cm-content').click();
    await portal.keyboard.press('Control+End');
    await portal.keyboard.type('zqmarker typed in the frame');
    const savedMsgs = await eventually(async () => { const m = await messages('note:saved'); return m.length && m; }, 'note:saved');
    const data = savedMsgs[0].data;
    assert(data.path === NOTE && data.brain === SLUG && /^[0-9a-f]{16,}$/.test(data.hash), JSON.stringify(data));
    assert(JSON.stringify(Object.keys(data).sort()) === JSON.stringify(['brain', 'hash', 'path', 'source', 'type']), 'no other field');
    await saved(f);
    const all = JSON.stringify(await portal.evaluate(() => window.msgs));
    assert(!all.includes('zqmarker') && !all.includes('Hello Acme'), 'no content in any message');
    assert((await A.read(SLUG, NOTE)).includes('zqmarker'), 'the note was saved, as the customer');
  });

  await test('embedded mode lasts across navigation in the frame, and sensitive screens refuse the frame', async () => {
    const f = frame();
    await row(f, OTHER).click();
    await f.locator('.md, .cm-content').first().waitFor();
    await eventually(() => f.url().includes('second.md'), 'the other note is open');
    assert(!(await f.locator('nav.activity').isVisible()), 'still no navigation of Memex');
    await eventually(async () => (await messages('note:open')).some((m) => m.data.path === OTHER), 'note:open for the other note');
    // Reloading the frame without the parameter keeps the mode.
    await f.evaluate(() => location.assign(location.pathname));
    await eventually(() => frame() && !frame().url().includes('embed'), 'reloaded without the parameter');
    await row(frame(), OTHER).waitFor();
    assert(!(await frame().locator('nav.activity').isVisible()), 'the mode is remembered by the frame');
    // Going to the settings from inside the app (a link the router
    // follows without loading a page): nothing to click on.
    const follow = (href) => frame().evaluate((href) => {
      const a = document.createElement('a');
      a.href = href;
      document.body.appendChild(a);
      a.click();
      a.remove();
    }, href);
    await follow('/settings/api-keys');
    await frame().locator('[data-state=not-in-frame]').waitFor();
    assert((await frame().locator('form[data-form=api-key]').count()) === 0, 'the settings are not shown in a frame');
    await follow('/oauth/authorize?client_id=x');
    await frame().locator('[data-state=not-in-frame]').waitFor();
    // Loading them directly in the frame: the browser refuses the page.
    for (const path of ['/settings/api-keys', '/oauth/authorize?client_id=x', '/admin']) {
      src.url = BASE + path;
      await portal.goto(PARENT);
      await eventually(() => frame() && frame().url().startsWith('chrome-error://'), `${path} is not framed`);
    }
  });

  await test('a site that is not listed cannot frame Memex at all', async () => {
    const other = await visitor.newPage();
    await other.goto(`http://localhost:${stranger.port}`);
    await eventually(() => other.frames().some((f) => f !== other.mainFrame() && f.url().startsWith('chrome-error://')), 'the frame was refused');
    await other.close();
  });

  await test('opened as a page of its own, a login link waits for a click; embedded mode can be left', async () => {
    const made = await withKey(apiKey, 'POST', '/login-links', { user: 'acme@example.org', redirect: `/b/${SLUG}/${enc(NOTE)}?embed=1` });
    const fresh = await newContext(browser);
    const solo = await fresh.newPage();
    watch(solo, 'solo');
    await solo.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
    await solo.goto(made.json.url);
    const button = solo.locator('button[type=submit]', { hasText: T.cont });
    await button.waitFor();
    await solo.waitForTimeout(600);
    assert(solo.url() === made.json.url, 'nothing was submitted by itself');
    await button.click();
    await row(solo, NOTE).waitFor();
    assert(!(await solo.locator('nav.activity').isVisible()), 'embedded mode, asked for by the link');
    await solo.goto(`${BASE}/b/${SLUG}?embed=0`);
    await solo.locator('nav.activity').waitFor();
    await fresh.close();
  });

  await test('no error was logged in the console', async () => {
    // Frames the browser refused are logged by it; they are what the tests above assert.
    const real = consoleErrors.filter((e) => !/frame-ancestors|Refused to frame|X-Frame-Options/i.test(e));
    assert(real.length === 0, real.join('\n'));
  });

  parent.close();
  stranger.server.close();
  await browser.close();
  process.exit(finish());
})().catch((e) => { console.error(e); process.exit(1); });
