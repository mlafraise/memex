// End-to-end suite of Local mode in the desktop app: choosing it at first
// run, working without a server, what the interface no longer offers, and
// adding a server space next to it afterwards, then moving a brain there.
//
// Like desktop.js, it runs against the test double of the local instance,
// or against a real one when DESKTOP_BASE is set. With a real instance the
// caller restarts the app between two runs:
//   PHASE=first    from the first-run screen to a brain with notes
//   PHASE=restart  everything is still there, then a server space and a move
// The double plays both in one run; it cannot show edits made on disk, a
// restart, or the folders of a brain that changes space (the core's own
// tests and the real instance cover those). AI access: the double only plays what the
// app window is told; with a real instance an MCP client goes through the
// endpoint of the device, and a stand-in for cloudflared plays the tunnel
// (no test opens a real one).
'use strict';
const crypto = require('crypto');
const fs = require('fs');
const http = require('http');
const path = require('path');
const { chromium } = require('playwright');
const { suite, assert, eventually, listen, LANG, WORK, PASSWORD } = require('./lib');
const double = require('./desktop-double');

const BASE = process.env.BASE;
const EMAIL = process.env.ADMIN_EMAIL || 'matteo.leroy@example.org';
const PHASE = process.env.PHASE || 'all';
const BRAIN = 'Carnet local';
const SLUG = 'carnet-local';

const T = {
  en: { badge: 'On this device only', nothing: 'Nothing leaves it', backup: 'back up the notes folder yourself', ai: 'AI assistants running on this device can connect', elsewhere: 'only if you open a tunnel', deviceOnly: 'Reachable only from this device', fromInternet: 'reachable from the internet', warned: 'can be reached from the internet', temporary: 'changes every time the tunnel starts', needs: 'This needs a Memex server', uploaded: 'next to the spaces you already have', stays: 'version history is not copied' },
  fr: { badge: 'Sur cet appareil uniquement', nothing: 'Rien n’en sort', backup: 'sauvegarde toi-même le dossier des notes', ai: 'Les assistants IA qui tournent sur cet appareil peuvent se connecter', elsewhere: 'seulement si tu ouvres un tunnel', deviceOnly: 'Joignable uniquement depuis cet appareil', fromInternet: 'joignable depuis Internet', warned: 'joignable depuis Internet', temporary: 'change à chaque démarrage du tunnel', needs: 'Ceci demande un serveur Memex', uploaded: 'à côté de ceux que tu as déjà', stays: 'historique des versions n’est pas copié' },
}[LANG];

// What the real instance remembers from one phase to the next.
const KEPT = path.join(WORK, 'local-ai.json');

// An MCP client running on this device: a program without cookies, at the
// endpoint for AI assistants.
function assistant(endpoint, redirect) {
  const call = (p, init = {}) => fetch(endpoint + p, { redirect: 'manual', ...init });
  const rpc = (token, method, params) => call('/mcp', {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json, text/event-stream', ...(token ? { authorization: `Bearer ${token}` } : {}) },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }),
  });
  return {
    rpc,
    // Discovery from the 401 challenge, then dynamic registration.
    async register(name) {
      const challenge = await rpc(null, 'tools/list', {});
      assert(challenge.status === 401, 'without a token: ' + challenge.status);
      const metadata = /resource_metadata="([^"]+)"/.exec(challenge.headers.get('www-authenticate'))[1];
      assert(metadata.startsWith(endpoint + '/'), 'the challenge names this endpoint: ' + metadata);
      const resource = await (await fetch(metadata)).json();
      assert(resource.resource === endpoint + '/mcp' && resource.authorization_servers[0] === endpoint, 'resource: ' + JSON.stringify(resource));
      const server = await (await call('/.well-known/oauth-authorization-server')).json();
      assert(server.issuer === endpoint, 'issuer: ' + server.issuer);
      const res = await fetch(server.registration_endpoint, {
        method: 'POST', headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ client_name: name, redirect_uris: [redirect], grant_types: ['authorization_code', 'refresh_token'], token_endpoint_auth_method: 'none' }),
      });
      assert(res.status === 201, 'registration: ' + res.status);
      return { server, id: (await res.json()).client_id };
    },
    // Where the client sends the browser of the user.
    authorization(client, verifier) {
      const challenge = crypto.createHash('sha256').update(verifier).digest('base64url');
      return `${client.server.authorization_endpoint}?${new URLSearchParams({
        response_type: 'code', client_id: client.id, redirect_uri: redirect, code_challenge: challenge,
        code_challenge_method: 'S256', state: 'st4te', scope: 'brain:read brain:write', resource: endpoint + '/mcp',
      })}`;
    },
    async tokens(client, code, verifier) {
      const res = await fetch(client.server.token_endpoint, {
        method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' },
        body: new URLSearchParams({ grant_type: 'authorization_code', code, redirect_uri: redirect, client_id: client.id, code_verifier: verifier, resource: endpoint + '/mcp' }),
      });
      return { status: res.status, ...(await res.json().catch(() => ({}))) };
    },
    async tool(token, name, args) {
      const res = await rpc(token, 'tools/call', { name, arguments: args });
      assert(res.status === 200, `${name}: ${res.status}`);
      const answer = (await res.json()).result;
      return { text: (answer.content[0] || {}).text || '', failed: answer.isError === true };
    },
  };
}

// A request at the endpoint under another name than its own, as it arrives
// through a tunnel or from a page that was pointed at this device.
function named(endpoint, host, p) {
  const at = new URL(endpoint);
  return new Promise((resolve, reject) => {
    const req = http.request({ host: at.hostname, port: at.port, path: p, headers: { host } }, (res) => {
      let body = '';
      res.on('data', (d) => (body += d));
      res.on('end', () => resolve({ status: res.statusCode, body }));
    });
    req.on('error', reject);
    req.end();
  });
}

(async () => {
  const browser = await chromium.launch();
  let local = null;
  let url = '';
  let secret = '';
  let real = false;
  if (process.env.DESKTOP_BASE) {
    const entry = new URL(process.env.DESKTOP_BASE);
    url = entry.origin;
    secret = entry.searchParams.get('secret') || '';
    real = await fetch(url + '/api/v1/desktop/state', { headers: { cookie: `memex_desktop=${secret}` } })
      .then((r) => r.ok)
      .catch(() => false);
  }
  if (!real && process.env.SETUP_KEY) {
    // A server of its own: the account is created here.
    const res = await fetch(BASE + '/api/v1/auth/bootstrap', {
      method: 'POST', headers: { 'content-type': 'application/json', origin: BASE },
      body: JSON.stringify({ key: process.env.SETUP_KEY, email: EMAIL, name: 'Mattéo Leroy', password: PASSWORD }),
    });
    assert(res.ok, 'the test account is created: ' + res.status);
  }
  if (!real) {
    local = await double.start(BASE);
    url = local.url;
    // The account that plays the local instance behind the double.
    const standIn = await fetch(url + '/__double/local-account', { method: 'POST', body: JSON.stringify({ email: EMAIL, password: PASSWORD }) });
    assert(standIn.ok, 'the stand-in account signs in');
  }
  const { test, skip, watch, unwatch, newContext, api, row, contextMenu, shot, finish, consoleErrors } = suite('local', url);
  console.log(`== local mode suite on ${url} (${real ? `real local instance, phase ${PHASE}` : 'test double of the local instance'}) ==`);
  const first = PHASE !== 'restart';
  const second = PHASE !== 'first';

  const serverCtx = await newContext(browser);
  const S = api(serverCtx, BASE);
  await S.post('/auth/login', { email: EMAIL, password: PASSWORD });

  const ctx = await newContext(browser, { deviceScaleFactor: 2 });
  if (real) await ctx.addCookies([{ name: 'memex_desktop', value: secret, url }]);
  const D = api(ctx, url);
  const page = await ctx.newPage();
  watch(page, 'local');
  await page.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
  const step = (n) => page.locator(`[data-connect][data-step="${n}"]`);
  const refused = async (p) => {
    const res = await D.raw(p);
    return res.status() === 409 && (await res.json()).error.code === 'error-local-mode';
  };

  if (first) {
    await test('first run: Local is one of three answers, and says what it means', async () => {
      // A device that has spaces starts over: they leave it (their notes
      // are moved aside, not deleted).
      const before = await D.get('/desktop/state');
      for (const space of before.spaces) await D.post('/desktop/spaces/remove', { space: space.id });
      await page.goto(url + '/');
      await page.waitForURL('**/connect');
      await step(1).waitFor();
      await page.locator('[data-action=next]').click();
      await step(2).waitFor();
      for (const mode of ['hosted', 'self_hosted', 'local']) await page.locator(`[data-mode=${mode}]`).waitFor();
      assert((await page.locator('[data-notice=local]').count()) === 0, 'nothing about Local before it is chosen');
      await page.locator('[data-mode=local]').click();
      const notice = page.locator('[data-notice=local]');
      await notice.waitFor();
      const text = await notice.innerText();
      for (const said of [T.nothing, T.backup, T.ai, T.elsewhere]) assert(text.includes(said), `the choice says: ${said}\n${text}`);
      assert((await page.locator('input[name=server], input[name=email], input[name=password]').count()) === 0, 'no address, no account, no password');
      await page.fill('input[name=local_name]', 'Ada');
      await shot(page, 'connect-local');
      await page.locator('[data-action=next]').click();
      // No sign-in step: straight to the folder, then into the app.
      await step(4).waitFor();
      await page.locator('[data-folder]').waitFor();
      await page.locator('[data-action=next]').click();
      await eventually(async () => !page.url().includes('/connect'), 'the app opens without a first sync');
      const state = await D.get('/desktop/state');
      assert(state.mode === 'local' && state.connected === false && state.server_url === null, 'Local: ' + JSON.stringify([state.mode, state.connected, state.server_url]));
      assert(state.user.name === 'Ada' && state.user.email === '', 'an identity without an address: ' + JSON.stringify(state.user));
      const status = await D.get('/status');
      assert(status.local === true && status.connected === false, 'the status says Local');
    });

    await test('local: a brain and its notes are created without a server', async () => {
      await page.goto(url + '/admin/brains');
      await page.locator('[data-action=new-brain]').click();
      await page.fill('input[name=brain-name]', BRAIN);
      await page.keyboard.press('Enter');
      await page.waitForURL(`**/b/${SLUG}`);
      await D.write(SLUG, 'Idées.md', '# Idées\n\nÉcrit hors ligne, mot-repère.\n');
      await D.write(SLUG, 'Projets/Plan.md', '# Plan\n');
      await row(page, 'Idées.md').waitFor();
      await row(page, 'Idées.md').click();
      await page.locator('.md', { hasText: 'mot-repère' }).waitFor();
      const found = await D.get(`/brains/${SLUG}/search?q=mot-rep%C3%A8re`);
      assert(found.hits.length === 1, 'the note is indexed locally');
      const history = await D.get(`/brains/${SLUG}/history/Id%C3%A9es.md`);
      assert(history.changes.length === 1, 'and has a local history');
      await shot(page, 'local-note');
    });

    if (real) {
      await test('local: an edit made by another program shows up', async () => {
        const folder = (await D.get('/desktop/state')).local_folder;
        assert(fs.existsSync(path.join(folder, SLUG, 'Idées.md')), 'the note is a plain file in the notes folder');
        fs.writeFileSync(path.join(folder, SLUG, 'Depuis un éditeur.md'), '# Écrit ailleurs\n\nligne-externe\n');
        fs.appendFileSync(path.join(folder, SLUG, 'Idées.md'), '\nAjouté dans un autre éditeur.\n');
        await row(page, 'Depuis un éditeur.md').waitFor({ timeout: 15000 });
        await eventually(async () => (await D.read(SLUG, 'Idées.md')).includes('Ajouté dans un autre éditeur'), 'the edit is read back');
        const history = await D.get(`/brains/${SLUG}/history/Id%C3%A9es.md`);
        assert(history.changes.length === 2 && history.changes[0].via === 'external', 'recorded as made outside the app: ' + JSON.stringify(history.changes.map((c) => c.via)));
      });
    } else {
      skip('local: an edit made by another program shows up', 'the test double has no folder; run-desktop.sh covers it');
    }

    await test('local: a note is archived, left out of search, and restored, without a server', async () => {
      const plan = 'Projets/Plan.md';
      await page.goto(`${url}/b/${SLUG}/${plan}`);
      await row(page, plan).waitFor();
      await contextMenu(page, plan, LANG === 'fr' ? 'Archiver' : 'Archive');
      await page.locator(`.tree [data-path="${plan}"][data-archived]`).waitFor();
      await page.locator('[data-banner=shelved]').waitFor();
      assert((await D.read(SLUG, plan)) === '---\narchived: true\n---\n# Plan\n', 'the state is in the file');
      assert((await D.get(`/brains/${SLUG}/search?q=Plan`)).hits.length === 0, 'left out of search');
      assert((await D.get(`/brains/${SLUG}/search?q=Plan&include_archived=true`)).hits.length === 1, 'found when asked for');
      const sort = await D.get(`/brains/${SLUG}/to-sort`);
      assert(Array.isArray(sort.notes) && sort.reads_recorded === true, 'the notes to sort are answered here: ' + JSON.stringify(sort));
      await page.locator('[data-action=restore-note]').click();
      await eventually(async () => (await D.read(SLUG, plan)) === '# Plan\n', 'restored to the same text');
      await eventually(async () => (await page.locator(`.tree [data-path="${plan}"][data-archived]`).count()) === 0, 'no longer muted');
      const history = await D.get(`/brains/${SLUG}/history/Projets/Plan.md`);
      assert(history.changes.length === 3, 'one entry per action: ' + history.changes.length);
    });

    await test('local: search is limited to a folder, without a server', async () => {
      const found = async (folder) => (await D.get(`/brains/${SLUG}/search?q=Plan&folder=${folder}`)).hits.map((h) => h.path);
      assert(JSON.stringify(await found('Projets')) === '["Projets/Plan.md"]', 'found in its folder: ' + (await found('Projets')));
      assert((await found('Ailleurs')).length === 0, 'and in no other');
      await page.goto(`${url}/search?q=Plan&folder=Projets`);
      await page.locator('.search-page [data-scope=folder] .name', { hasText: /^Projets$/ }).waitFor();
      await page.locator('[data-list=hits] .hit .path', { hasText: 'Projets/Plan.md' }).waitFor();
      await page.goto(`${url}/search?q=Plan&folder=Ailleurs`);
      await page.locator('.search-page .empty').waitFor();
    });

    await test('local: nothing is offered that needs a server', async () => {
      await page.goto(`${url}/b/${SLUG}`);
      await page.locator('[data-local-mode]', { hasText: T.badge }).waitFor();
      assert((await page.locator('[data-sync], [data-sync-dot]').count()) === 0, 'no sync status: nothing syncs');
      assert((await page.locator('[data-action=share-folder]').count()) === 0, 'no sharing');
      await page.locator('.avatar-btn').click();
      await page.locator('[data-field=account-line]', { hasText: T.badge }).waitFor();
      const menu = page.locator('.menu');
      assert((await menu.locator('a[href="/admin/brains"]').count()) === 1, 'brains are managed from the menu');
      assert((await menu.locator('a[href="/settings/connected"]').count()) === 1, 'the AIs connected to this device are listed from the menu');
      assert((await menu.locator('a[href="/admin/members"], a[href="/admin/settings"], [data-action=sign-out]').count()) === 0, 'no members, administration or sign-out in the menu');
      await page.keyboard.press('Escape');

      await page.goto(url + '/settings/profile');
      await page.locator('[data-note=local-profile]').waitFor();
      assert((await page.locator('input[name=email], [data-panel=password], [data-panel=delete-account]').count()) === 0, 'no address, password or account to delete');
      assert((await page.locator('.subnav a[href="/settings/notifications"]').count()) === 0, 'no notifications tab');
      await page.locator('[data-panel=usage]').waitFor();
      await page.goto(url + '/settings/notifications');
      await page.locator('[data-panel=needs-server]', { hasText: T.needs }).waitFor();
      await page.goto(url + '/settings/connected');
      // AI assistants: possible on this device, and off until asked for.
      await page.locator('[data-panel=local-ai][data-enabled=false]', { hasText: T.ai }).waitFor();
      await page.locator('[data-panel=local-ai] [data-note=ai-off]').waitFor();
      await page.locator('[data-empty=ais]').waitFor();

      await page.goto(url + '/settings/device');
      const device = page.locator('[data-panel=device]');
      await device.locator('[data-field=mode][data-mode=local]').waitFor();
      assert((await device.locator('[data-field=server]').innerText()) === '', 'no server to name');
      const explained = await page.locator('[data-panel=local-mode]').innerText();
      for (const said of [T.nothing, T.backup, T.ai, T.elsewhere]) assert(explained.includes(said), `"This device" says: ${said}`);
      assert((await page.locator('[data-action=disconnect], [data-panel=sync]').count()) === 0, 'nothing to disconnect from, nothing to sync');
      // A server is added next to this space, never in its place.
      await page.locator('[data-panel=spaces] [data-action=add-space]').waitFor();
      assert((await page.locator('[data-panel=spaces] [data-table=spaces] tbody tr').count()) === 1, 'one space: this device');
      await shot(page, 'device-local');

      // "Members and sharing" is the list of brains, which can be renamed.
      await page.goto(url + '/admin/members');
      const brains = page.locator('[data-table=brains]');
      await brains.locator(`[data-brain=${SLUG}]`).waitFor();
      assert((await page.locator('.subnav a[href="/admin/members"], .subnav a[href="/admin/invitations"]').count()) === 0, 'no members, no invitations');
      await brains.locator(`[data-brain=${SLUG}] [data-action=rename]`).click();
      await page.fill('input[name=brain-name]', BRAIN + ' 2');
      await page.keyboard.press('Enter');
      await brains.locator(`[data-brain=${SLUG}]`, { hasText: BRAIN + ' 2' }).waitFor();
      await brains.locator(`[data-brain=${SLUG}] [data-action=delete]`).click();
      await page.locator('[data-note=local-delete]').waitFor();
      await page.keyboard.press('Escape');

      // What only a server does is refused by the app itself, not relayed.
      for (const p of ['/users', '/invitations', '/me/notifications', `/brains/${SLUG}/grants`]) {
        assert(await refused(p), `${p} is refused in Local mode`);
      }
      const res = await ctx.request.post(url + '/api/v1/desktop/disconnect', { data: { remove_local_data: true }, headers: { origin: url } });
      assert(res.status() === 409, 'no request removes the only copy');

      // At phone size.
      const phone = await newContext(browser, { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, storageState: await ctx.storageState() });
      const mp = await phone.newPage();
      watch(mp, 'phone-local');
      await mp.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
      await mp.goto(url + '/settings/more');
      await mp.locator('[data-list=tools] a[href="/admin/brains"]').waitFor();
      await mp.locator('a[href="/settings/connected"]').waitFor();
      assert((await mp.locator('a[href="/settings/notifications"], a[href="/admin/members"], [data-action=sign-out]').count()) === 0, 'the same on a phone');
      await mp.locator('[data-list=settings] a[href="/settings/device"]').tap();
      await mp.locator('[data-panel=local-mode]').waitFor();
      assert(await mp.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'fits the screen');
      await shot(mp, 'mobile-device-local');
      await phone.close();
      unwatch(mp);
      assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
    });

    await test('local: AI access is off until turned on, then says it only answers this device', async () => {
      const before = await D.get('/desktop/ai');
      assert(before.available && !before.enabled && !before.listening && before.url === null, 'off: ' + JSON.stringify(before));
      await page.goto(url + '/settings/device');
      const panel = page.locator('[data-panel=ai-access]');
      await panel.locator('[data-note=ai-off]').waitFor();
      assert(!(await panel.locator('[data-action=ai-toggle]').isChecked()), 'the switch is off');
      assert((await page.locator('[data-field=ai-url], [data-panel=ai-tunnel]').count()) === 0, 'no address, no tunnel to open');
      await panel.locator('[data-action=ai-toggle]').check();
      await panel.locator('[data-note=ai-device-only]', { hasText: T.deviceOnly }).waitFor();
      const address = await panel.locator('[data-field=ai-url] input').inputValue();
      assert(/^http:\/\/127\.0\.0\.1:\d+\/mcp$/.test(address), 'a loopback address: ' + address);
      const ai = await D.get('/desktop/ai');
      assert(ai.enabled && ai.listening && ai.url === address && ai.tunnel.status === 'off', 'on, no tunnel: ' + JSON.stringify(ai));
      await page.locator('[data-panel=ai-tunnel][data-status=off]').waitFor();
      await shot(page, 'device-local-ai');
      if (real) {
        const endpoint = address.replace(/\/mcp$/, '');
        assert(endpoint !== url, 'the endpoint is not the address of the app');
        // Nothing of the app is served there, even with the secret of the app.
        for (const p of ['/api/v1/desktop/state', '/api/v1/brains', '/api/v1/desktop/ai', '/settings/device']) {
          const res = await fetch(endpoint + p, { headers: { cookie: `memex_desktop=${secret}` } });
          assert(res.status === 404, `${p} at the endpoint: ${res.status}`);
        }
        // A page of another site, or the endpoint under another name.
        const foreign = await fetch(endpoint + '/oauth/register', { method: 'POST', headers: { 'content-type': 'application/json', origin: 'https://evil.example' }, body: '{}' });
        assert(foreign.status === 403, 'a foreign origin is refused: ' + foreign.status);
        assert((await named(endpoint, 'evil.example', '/.well-known/oauth-authorization-server')).status === 403, 'a foreign host name is refused');
      }
      await page.goto(url + '/settings/connected');
      await page.locator('[data-panel=local-ai][data-enabled=true] [data-note=ai-device-only]').waitFor();
      const shown = await page.locator('.copy-field input').first().inputValue();
      assert(shown === address, 'the same address where the AIs are listed: ' + shown);
    });

    await test('local: an AI client asks in a browser, the answer is given in the app', async () => {
      const callback = await listen((req, res) => res.end('ok'));
      const redirect = `http://127.0.0.1:${callback.port}/callback`;
      const endpoint = (await D.get('/desktop/ai')).url.replace(/\/mcp$/, '');
      const client = real ? assistant(endpoint, redirect) : null;
      // The browser of the user, sent there by the client: another profile
      // than the app's, without anything of it.
      const outside = await newContext(browser);
      const tab = await outside.newPage();
      const ask = async (name) => {
        if (!real) {
          const res = await fetch(url + '/__double/ai-request', { method: 'POST', body: JSON.stringify({ client_name: name }) });
          assert(res.ok, 'the double takes the request');
          return { code: (await res.json()).code };
        }
        const registered = await client.register(name);
        const verifier = crypto.randomBytes(32).toString('base64url');
        await tab.goto(client.authorization(registered, verifier));
        await tab.waitForURL('**/oauth/authorize/wait?request=*');
        assert((await tab.locator('body').innerText()).includes(name), 'the browser page names the client');
        assert((await tab.locator('button, input, form, script').count()) === 0, 'and offers nothing to press');
        assert((await outside.cookies()).length === 0, 'the browser gets no session');
        return { registered, verifier, code: await tab.locator('[data-code]').getAttribute('data-code') };
      };

      await page.goto(`${url}/b/${SLUG}`);
      const asked = await ask('Assistant de test');
      // Wherever the user is in the app, the request shows up.
      const banner = page.locator('[data-ai-request]');
      await banner.waitFor({ timeout: 15000 });
      assert((await banner.innerText()).includes('Assistant de test') && (await banner.innerText()).includes(asked.code), 'the app names the client and shows the code of the page: ' + (await banner.innerText()));
      await shot(page, 'local-ai-request');
      await banner.locator('[data-action=review-request]').click();
      await page.waitForURL('**/ai/request/*');
      const form = page.locator('[data-consent=form]');
      await form.waitFor();
      assert((await form.locator('h1').innerText()).startsWith('Assistant de test'), 'the consent screen of a server, in the app');
      const origin = form.locator('[data-field=request-origin]');
      assert((await origin.getAttribute('data-code')) === asked.code && (await origin.getAttribute('data-remote')) === 'false', 'asked from this device, same code');
      assert((await form.locator('[data-redirect-host]').getAttribute('data-redirect-host')) === '127.0.0.1', 'where the client is sent back');
      const rowOf = (p) => form.locator(`.consent-row[data-path="${p}"]`);
      assert(!(await rowOf('').locator('input[type=checkbox]').isChecked()), 'the whole brain is not pre-ticked');
      assert(await rowOf('Projets').locator('input[type=checkbox]').isChecked(), 'its folder is');
      await form.locator('[data-option=create-brains]').waitFor();
      assert((await page.locator('[data-ai-request]').count()) === 0, 'no banner over the request being reviewed');
      await shot(page, 'local-ai-consent');
      await form.locator('[data-action=approve]').click();
      await page.locator('[data-consent=done][data-decision=approved]').waitFor();
      assert((await D.get('/desktop/ai')).requests.length === 0, 'nothing waits any more');

      if (real) {
        // The browser page goes on by itself, back to the client.
        await tab.waitForURL(`${redirect}?*`, { timeout: 30000 });
        const back = new URL(tab.url());
        assert(back.searchParams.get('state') === 'st4te' && back.searchParams.get('code'), 'the client gets its code: ' + back.search);
        const tokens = await client.tokens(asked.registered, back.searchParams.get('code'), asked.verifier);
        assert(tokens.status === 200 && tokens.access_token, 'tokens: ' + JSON.stringify(tokens));
        const token = tokens.access_token;
        const brains = await client.tool(token, 'list_brains', {});
        assert(!brains.failed && brains.text.includes(BRAIN), 'list_brains: ' + brains.text);
        const found = await client.tool(token, 'search', { brain: SLUG, query: 'Plan' });
        assert(!found.failed && found.text.includes('Projets/Plan.md'), 'search: ' + found.text);
        const outsideFolder = await client.tool(token, 'read_note', { brain: SLUG, path: 'Idées.md' });
        assert(outsideFolder.failed, 'a note outside the granted folder stays out of reach: ' + outsideFolder.text);
        const written = await client.tool(token, 'write_note', { brain: SLUG, path: 'Projets/Depuis une IA.md', content: 'écrit par un assistant\n' });
        assert(!written.failed, 'write_note: ' + written.text);
        await eventually(async () => (await D.read(SLUG, 'Projets/Depuis une IA.md')).includes('écrit par un assistant'), 'the note is in the brain');
        const folder = (await D.get('/desktop/state')).local_folder;
        await eventually(async () => fs.existsSync(path.join(folder, SLUG, 'Projets', 'Depuis une IA.md')), 'and in the notes folder');
        fs.writeFileSync(KEPT, JSON.stringify({ endpoint, token }));
        await page.goto(url + '/settings/connected');
        const line = page.locator('.grant-row[data-client="Assistant de test"]');
        await line.getByText('Projets').waitFor();
        await shot(page, 'local-ai-connected');
      } else {
        const decision = (await (await fetch(url + '/__double/log')).json()).filter((l) => l.call === 'ai-decision').pop();
        assert(decision && decision.body.approve === true && decision.body.restrictions.length === 1 && decision.body.restrictions[0].path === 'Projets', 'the app sent the choice: ' + JSON.stringify(decision));
      }

      // A second client is refused.
      await page.goto(`${url}/b/${SLUG}`);
      const other = await ask('Autre assistant');
      await page.locator('[data-ai-request] [data-action=review-request]').click();
      await page.locator('[data-consent=form] [data-action=deny]').click();
      await page.locator('[data-consent=done][data-decision=refused]').waitFor();
      if (real) {
        await tab.waitForURL(`${redirect}?*error=access_denied*`, { timeout: 30000 });
        const refusedTokens = await client.tokens(other.registered, 'no-code', other.verifier);
        assert(refusedTokens.status === 400, 'no token for the refused client: ' + refusedTokens.status);
        await page.goto(url + '/settings/connected');
        await page.locator('.grant-row[data-client="Assistant de test"]').waitFor();
        assert((await page.locator('.grant-row[data-client="Autre assistant"]').count()) === 0, 'the refused client is not connected');
      }
      await outside.close();
      callback.server.close();
    });

    await test('local: a tunnel is opened on request, says what it exposes, and closes', async () => {
      await page.goto(url + '/settings/device');
      const tunnel = page.locator('[data-panel=ai-tunnel]');
      await tunnel.locator('[data-note=tunnel-warning]', { hasText: T.warned }).waitFor();
      assert((await D.get('/desktop/ai')).tunnel.status === 'off', 'closed until asked for');
      // A permanent tunnel needs its public name and its token.
      await tunnel.locator('input[name=tunnel-kind][value=named]').check();
      await tunnel.locator('input[name=tunnel-hostname]').fill('');
      await tunnel.locator('[data-action=tunnel-open]').click();
      await page.locator('[data-panel=ai-access] .form-error').waitFor();
      assert((await D.get('/desktop/ai')).tunnel.status === 'off', 'still closed');
      await tunnel.locator('input[name=tunnel-kind][value=quick]').check();
      await tunnel.locator('[data-action=tunnel-open]').click();
      await tunnel.locator('[data-note=tunnel-on]', { hasText: T.fromInternet }).waitFor();
      const address = await tunnel.locator('[data-field=tunnel-url] input').inputValue({ timeout: 15000 });
      assert(/^https:\/\/[a-z0-9-]+\.trycloudflare\.com\/mcp$/.test(address), 'a public address: ' + address);
      await tunnel.locator('[data-note=tunnel-temporary]', { hasText: T.temporary }).waitFor();
      assert((await page.locator('[data-note=ai-device-only]').count()) === 0, 'no longer said to be reachable from this device only');
      await page.locator('[data-field=ai-url] input').waitFor();
      await shot(page, 'device-local-tunnel');
      const endpoint = (await D.get('/desktop/ai')).url.replace(/\/mcp$/, '');
      const host = new URL(address).host;
      if (real) {
        const metadata = await named(endpoint, host, '/.well-known/oauth-authorization-server');
        assert(metadata.status === 200 && JSON.parse(metadata.body).issuer === `https://${host}`, 'through the tunnel the instance goes by its public name: ' + metadata.body);
        assert((await named(endpoint, host, '/api/v1/desktop/state')).status === 404, 'the app itself is not exposed');
        assert((await named(endpoint, 'another.trycloudflare.com', '/')).status === 403, 'another public name is not ours');
      }
      await page.goto(url + '/settings/connected');
      await page.locator('[data-panel=local-ai] [data-note=tunnel-on]').waitFor();
      await page.goto(url + '/settings/device');
      await page.locator('[data-panel=ai-tunnel] [data-action=tunnel-close]').click();
      await page.locator('[data-panel=ai-tunnel][data-status=off]').waitFor();
      await page.locator('[data-panel=ai-access] [data-note=ai-device-only]').waitFor();
      if (real) assert((await named(endpoint, host, '/.well-known/oauth-authorization-server')).status === 403, 'closed: the public name is refused again');
      assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
    });
  }

  if (second) {
    if (real) {
      await test('restart: Local mode, the brain and every note are still there', async () => {
        const state = await D.get('/desktop/state');
        assert(state.mode === 'local' && state.user.name === 'Ada', 'still Local, same identity: ' + JSON.stringify([state.mode, state.user]));
        await page.goto(`${url}/b/${SLUG}`);
        for (const note of ['Idées.md', 'Depuis un éditeur.md', 'Projets']) await row(page, note).waitFor();
        assert((await D.read(SLUG, 'Idées.md')).includes('Ajouté dans un autre éditeur'), 'with the edit made outside the app');
        const brains = (await D.get('/brains')).brains;
        assert(brains.length === 1 && brains[0].name === BRAIN + ' 2', 'the renamed brain: ' + JSON.stringify(brains.map((b) => b.name)));
        // Written while the app was closed.
        fs.writeFileSync(path.join(state.local_folder, SLUG, 'Pendant la pause.md'), 'écrit application fermée\n');
        await row(page, 'Pendant la pause.md').waitFor({ timeout: 15000 });
      });

      await test('restart: AI access is back at the same address, the tunnel is not', async () => {
        const kept = JSON.parse(fs.readFileSync(KEPT, 'utf8'));
        const ai = await D.get('/desktop/ai');
        assert(ai.enabled && ai.listening && ai.url === kept.endpoint + '/mcp', 'the same address: ' + JSON.stringify([ai.url, kept.endpoint]));
        assert(ai.tunnel.status === 'off' && ai.tunnel.url === null, 'a tunnel never starts by itself: ' + JSON.stringify(ai.tunnel));
        const client = assistant(kept.endpoint, '');
        assert(!(await client.tool(kept.token, 'list_brains', {})).failed, 'the assistant approved before still works');
        // Revoked where the AIs are listed.
        await page.goto(url + '/settings/connected');
        const line = page.locator('.grant-row[data-client="Assistant de test"]');
        await line.waitFor();
        page.__accept = true;
        await line.locator('.btn.danger').click();
        await page.locator('[data-empty=ais]').waitFor();
        page.__accept = false;
        assert((await client.rpc(kept.token, 'tools/list', {})).status === 401, 'a revoked assistant is refused');
      });
    } else {
      skip('restart: Local mode, the brain and every note are still there', 'the test double has no restart; run-desktop.sh covers it');
    }

    const spacesOf = async () => (await D.get('/desktop/state')).spaces;
    // Shows another space from the switcher: the window starts again from it.
    const switchTo = async (id) => {
      await page.locator('.activity [data-action=spaces]').click();
      await page.locator(`.menu [data-space="${id}"]`).click();
      await eventually(async () => (await page.locator('.activity [data-action=spaces]').getAttribute('data-space').catch(() => '')) === id, 'the window shows the other space', 15000);
    };

    await test('a server space is added next to Local: nothing moves, both are in the switcher', async () => {
      const localId = (await D.get('/desktop/state')).space;
      const aiBefore = await D.get('/desktop/ai');
      await page.goto(url + '/settings/device');
      await page.locator('[data-panel=spaces] [data-action=add-space]').click();
      await page.waitForURL('**/connect?add=1');
      await step(2).waitFor();
      const notice = page.locator('[data-notice=add-space]');
      await notice.waitFor();
      assert((await notice.innerText()).includes(T.uploaded), `the screen says: ${T.uploaded}\n${await notice.innerText()}`);
      assert((await page.locator('[data-mode=hosted]').count()) === 1 && (await page.locator('[data-mode=local]').count()) === 0, 'a device has one Local space: it is not offered again');
      await shot(page, 'connect-add-space');
      await page.locator('[data-mode=self_hosted]').click();
      await page.fill('input[name=server]', BASE);
      await page.locator('[data-action=next]').click();
      await step(3).waitFor();
      await page.fill('input[name=email]', EMAIL);
      await page.fill('input[name=password]', 'not the password');
      await page.locator('[data-action=connect]').click();
      await page.locator('.form-error').waitFor();
      let state = await D.get('/desktop/state');
      assert(state.mode === 'local' && state.spaces.length === 1, 'a refused sign-in adds nothing');
      await page.fill('input[name=password]', PASSWORD);
      await page.locator('[data-action=connect]').click();
      // The notes folder is already chosen: straight to the first sync.
      await step(5).waitFor();
      state = await D.get('/desktop/state');
      // Under run-desktop.sh the test server also stands in for the official instance.
      assert(state.connected && state.mode !== 'local' && state.server_url === BASE, 'linked: ' + JSON.stringify([state.mode, state.server_url]));
      assert(state.spaces.length === 2 && state.space !== localId, 'a second space, now the one shown: ' + JSON.stringify(state.spaces.map((s) => s.name)));
      const kept = state.spaces.find((s) => s.id === localId);
      const added = state.spaces.find((s) => s.id === state.space);
      assert(kept && kept.mode === 'local' && added.connected, 'Local is still there: ' + JSON.stringify(state.spaces));
      assert(added.folder !== kept.folder && added.folder.startsWith(state.notes_folder) && kept.folder.startsWith(state.notes_folder), 'each space has its folder in the notes folder: ' + JSON.stringify([kept.folder, added.folder]));
      await page.locator('[data-action=open]').click();
      await eventually(async () => !page.url().includes('/connect'), 'the app opens');
      await page.locator('.avatar-btn').click();
      await page.locator('[data-field=account-line]', { hasText: EMAIL }).waitFor();
      assert((await page.locator('.menu a[href="/settings/connected"]').count()) === 1, 'an ordinary connected space');
      await page.keyboard.press('Escape');
      // Both spaces in the switcher, each with what it is.
      await page.locator('.activity [data-action=spaces]').click();
      const items = page.locator('.menu .space-item');
      assert((await items.count()) === 2, 'two spaces in the switcher');
      assert((await page.locator(`.menu [data-space="${added.id}"]`).getAttribute('aria-checked')) === 'true', 'the new one is shown');
      assert((await page.locator(`.menu [data-space="${localId}"]`).getAttribute('data-space-status')) === 'ui-space-status-local', 'Local says it is on this device only');
      await shot(page, 'spaces-two');
      await page.keyboard.press('Escape');
      if (real) {
        // Nothing went from one space to the other.
        assert(!(await S.get('/brains')).brains.some((b) => b.name === BRAIN + ' 2'), 'the brain of the device was not sent to the account');
        assert(!(await D.get('/brains')).brains.some((b) => b.name === BRAIN + ' 2'), 'and is not listed in the space of the account');
        assert(fs.existsSync(path.join(kept.folder, SLUG, 'Idées.md')), 'its folder did not move');
      }
      // AI access belongs to the Local space, which is still there: unchanged.
      const ai = await D.get('/desktop/ai');
      assert(ai.available && ai.enabled === aiBefore.enabled && ai.url === aiBefore.url, 'AI access is as it was: ' + JSON.stringify([aiBefore.url, ai.url]));
      // The server space has no endpoint of its own: AIs connect to its server.
      await page.goto(url + '/settings/connected');
      const field = page.locator('.copy-field input');
      await field.first().waitFor();
      assert((await field.first().inputValue()) === `${BASE}/mcp`, 'the AIs of this space connect to its server');
      assert((await page.locator('[data-panel=local-ai]').count()) === 0, 'the endpoint of the device is not offered here');
      // Back to Local: its brain, its badge, nothing of the account.
      await switchTo(localId);
      await page.goto(`${url}/b/${SLUG}`);
      await page.locator('[data-local-mode]', { hasText: T.badge }).waitFor();
      await row(page, 'Idées.md').waitFor();
      assert((await D.get('/desktop/state')).mode === 'local', 'the Local space is shown again');
      assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
    });

    await test('moving a brain: copy by default, the dialog says what is not carried, then Local → server', async () => {
      const spaces = await spacesOf();
      const from = spaces.find((s) => s.mode === 'local');
      const to = spaces.find((s) => s.mode !== 'local');
      await page.goto(url + '/admin/brains');
      await page.locator(`[data-table=brains] [data-brain=${SLUG}] [data-action=copy-brain]`).click();
      const form = page.locator('[data-form=move-brain]');
      await form.waitFor();
      assert((await form.locator('select[name=to]').inputValue()) === to.id, 'the other space is the target');
      assert((await form.locator('[data-notice=copy]').innerText()).includes(T.stays), `the dialog says: ${T.stays}`);
      assert(!(await form.locator('input[name=remove_source]').isChecked()), 'a copy by default: the brain stays where it is');
      assert((await form.locator('[data-notice=move]').count()) === 0, 'nothing about removal until it is asked for');
      await form.locator('input[name=remove_source]').check();
      await form.locator('[data-notice=move]').waitFor();
      await shot(page, 'brain-move');
      await form.locator('[data-action=move-brain-confirm]').click();
      const line = page.locator('[data-list=moves] [data-move]');
      await line.waitFor();
      await eventually(async () => (await line.getAttribute('data-stage')) === 'done', 'the move ends, verified', 60000);
      await shot(page, 'brain-moved');
      const moved = (await D.get('/desktop/state')).moves[0];
      assert(moved.from_space === from.id && moved.to_space === to.id && moved.remove_source === true, 'from Local to the account: ' + JSON.stringify(moved));
      await line.locator('[data-action=dismiss-move]').click();
      await eventually(async () => (await page.locator('[data-list=moves]').count()) === 0, 'the line goes once read');
      assert((await D.get('/desktop/state')).moves.length === 0, 'and is forgotten');
      const copy = await eventually(async () => (await S.get('/brains')).brains.find((b) => b.slug === moved.to_slug), 'the brain exists on the server');
      await eventually(async () => (await S.raw(`/brains/${copy.id}/files/Projets/Plan.md`)).ok(), 'with its notes', 20000);
      assert((await S.read(copy.id, 'Idées.md')).includes('mot-repère'), 'word for word');
      if (real) {
        for (const [note, said] of [['Idées.md', 'Ajouté dans un autre éditeur'], ['Depuis un éditeur.md', 'ligne-externe'], ['Pendant la pause.md', 'application fermée']]) {
          await eventually(async () => (await S.read(copy.id, note)).includes(said), `${note} is on the server`, 20000);
        }
        // The brain left the Local space; its folder was kept aside, not deleted.
        await eventually(async () => !(await D.get('/brains')).brains.some((b) => b.slug === SLUG), 'the brain is no longer in the Local space');
        const aside = path.join(from.folder, '.memex-orphaned');
        const keptAside = fs.existsSync(aside) ? fs.readdirSync(aside).filter((name) => name.startsWith(SLUG + '-')) : [];
        assert(keptAside.length === 1 && fs.readFileSync(path.join(aside, keptAside[0], 'Idées.md'), 'utf8').includes('mot-repère'), 'the folder it had is kept aside, whole: ' + JSON.stringify(keptAside));
        assert(!fs.existsSync(path.join(from.folder, SLUG)), 'and is no longer a brain of the Local space');
        // In the space of the account it is an ordinary synced brain.
        await switchTo(to.id);
        const folder = path.join(to.folder, copy.slug);
        assert(fs.readFileSync(path.join(folder, 'Idées.md'), 'utf8').includes('mot-repère'), 'the copy is a folder of the other space');
        assert(!fs.existsSync(path.join(to.folder, '.memex-orphaned')), 'nothing was set aside there');
        await eventually(async () => {
          const brain = (await D.get('/desktop/state')).sync.brains.find((b) => b.id === copy.id);
          return brain && brain.pending === 0 && brain.status === 'idle';
        }, 'the brain is in sync', 20000);
        // And back: the server's edits arrive in that folder.
        await S.write(copy.id, 'Depuis le serveur.md', 'retour\n');
        await eventually(async () => fs.existsSync(path.join(folder, 'Depuis le serveur.md')), 'a note written on the server lands in the folder', 20000);
        await page.goto(`${url}/b/${copy.slug}`);
        await row(page, 'Depuis le serveur.md').waitFor({ timeout: 15000 });
        // From a server, a brain is copied, never taken away.
        await page.goto(url + '/admin/brains');
        await page.locator(`[data-table=brains] [data-brain=${copy.slug}] [data-action=copy-brain]`).click();
        await form.waitFor();
        assert((await form.locator('input[name=remove_source]').count()) === 0, 'no way to remove a brain from its server here');
        await form.locator('[data-note=copy-only]').waitFor();
        await page.keyboard.press('Escape');
      }
      assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
    });

    await test('removing the Local space says what is kept and what is not', async () => {
      const spaces = await spacesOf();
      const localId = spaces.find((s) => s.mode === 'local').id;
      if ((await D.get('/desktop/state')).space !== localId) await switchTo(localId);
      await page.goto(url + '/settings/device');
      await page.locator(`[data-table=spaces] [data-space="${localId}"] [data-action=remove-space]`).click();
      const form = page.locator('[data-form=remove-space]');
      await form.waitFor();
      const said = await form.innerText();
      assert(said.includes((await D.get('/desktop/state')).notes_folder), 'the dialog names the notes folder: ' + said);
      await shot(page, 'space-remove-local');
      await form.locator('[data-action=remove-space-confirm]').click();
      // The window goes on with the space that is left.
      await eventually(async () => (await spacesOf()).length === 1, 'the Local space left the device');
      await eventually(async () => (await page.locator('.activity [data-action=spaces]').getAttribute('data-space').catch(() => '')) !== localId && !page.url().includes('/connect'), 'the other space is shown', 15000);
      const state = await D.get('/desktop/state');
      assert(state.connected && state.mode !== 'local', 'the space of the account: ' + JSON.stringify([state.mode, state.connected]));
      // AI access went with the Local space.
      const ai = await D.get('/desktop/ai');
      assert(!ai.available && !ai.listening, 'no endpoint without a Local space: ' + JSON.stringify(ai));
      if (real) {
        const kept = JSON.parse(fs.readFileSync(KEPT, 'utf8'));
        const answered = await fetch(kept.endpoint + '/mcp', { method: 'POST' }).then(() => true).catch(() => false);
        assert(!answered, 'nothing listens at the endpoint any more');
        const aside = fs.readdirSync(state.notes_folder).filter((name) => /^Local \(removed /.test(name));
        assert(aside.length === 1, 'the folder of the space was moved aside, not deleted: ' + JSON.stringify(fs.readdirSync(state.notes_folder)));
      }
      // "Add a space" offers Local again, now that there is none.
      await page.goto(url + '/connect?add=1');
      await step(2).waitFor();
      await page.locator('[data-mode=local]').waitFor();
      await page.locator('[data-action=back]').click();
      await eventually(async () => !page.url().includes('/connect'), 'back to the notes, nothing changed');
      assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
    });

    if (!real) {
      // The double made its copies on the shared test server: leave it as it was.
      for (const made of (await S.get('/brains')).brains.filter((b) => b.name.startsWith(BRAIN))) await S.del(`/brains/${made.id}`);
    }
  }

  await browser.close();
  if (local) local.close();
  process.exit(finish());
})().catch((e) => { console.error(e); process.exit(1); });
