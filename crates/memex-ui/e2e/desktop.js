// End-to-end suite of the desktop mode: onboarding, sync status, conflicts,
// "This device". The local instance is played by a test double
// (desktop-double.js) in front of the real test server, unless DESKTOP_BASE
// points to a real local instance.
'use strict';
const { chromium } = require('playwright');
const { suite, assert, eventually, sleep, enc, LANG, PASSWORD } = require('./lib');
const double = require('./desktop-double');

const BASE = process.env.BASE;
const EMAIL = process.env.ADMIN_EMAIL || 'matteo.leroy@example.org';
const SLUG = 'mon-agence';

const T = {
  en: { insecure: 'not encrypted', invalid: 'does not look like a server address', wrong: 'Wrong e-mail or password', offline: 'You are offline', needs: 'Needs a connection', pending: '3 changes to send', conflict: '1 conflict', upToDate: 'Up to date', copy: 'my version', lastAdmin: 'last administrator', neverDeleted: /No note is deleted/, hostedDown: 'cannot be reached right now' },
  fr: { insecure: 'pas chiffrée', invalid: 'ne ressemble pas à une adresse', wrong: 'E-mail ou mot de passe incorrect', offline: 'Tu es hors ligne', needs: 'Connexion nécessaire', pending: '3 modifications à envoyer', conflict: '1 conflit', upToDate: 'À jour', copy: 'ma version', lastAdmin: 'dernier administrateur', neverDeleted: /Aucune note n’est supprimée/, hostedDown: 'est injoignable pour le moment' },
}[LANG];

// A stand-in for the shell's `window.__TAURI__`, injected before the app
// starts. It records every invocation in `window.__invoked` and answers
// from `config`; a command it does not know is rejected, like the real one.
function shellStub(config) {
  window.__invoked = [];
  const answers = {
    app_info: () => config.info,
    pick_folder: () => config.pick === undefined ? null : config.pick,
    check_for_updates: () => config.update,
    reveal_path: () => null,
    open_external: () => null,
  };
  if (config.info && config.info.save_file) answers.save_file = () => null;
  window.__TAURI__ = { core: { invoke: (command, args) => {
    window.__invoked.push([command, args || null]);
    return command in answers && answers[command]() !== undefined ? Promise.resolve(answers[command]()) : Promise.reject(new Error('unknown command ' + command));
  } } };
}
// Folders of the test double; a real local instance uses real ones, given by
// the caller (DESKTOP_FOLDER is the default it was started with).
const DEFAULT_FOLDER = process.env.DESKTOP_FOLDER || '/home/demo/Memex';
const NOTES_FOLDER = process.env.DESKTOP_NOTES || '/home/demo/Notes';
// The folder of a space inside the notes folder is named after its server.
const SPACE_FOLDER = new URL(BASE).host.replace(/[^A-Za-z0-9._-]+/g, '-');
const DESKTOP_INFO = { version: '1.2.3', platform: 'macos', arch: 'aarch64', mobile: false, self_update: true };
const PHONE_INFO = { version: '1.2.3', platform: 'ios', arch: 'aarch64', mobile: true, self_update: false };

(async () => {
  const browser = await chromium.launch();
  // The capability probe: a real local instance answers /desktop/state.
  let local = null;
  // DESKTOP_BASE is the entry URL the app prints: it carries the per-launch
  // secret, which the local instance then expects as a cookie.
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
  if (!real) {
    local = await double.start(BASE);
    url = local.url;
  }
  const { test, skip, watch, unwatch, newContext, api, row, shot, finish, consoleErrors } = suite('desktop', url);
  console.log(`== desktop suite on ${url} (${real ? 'real local instance' : 'test double of the local instance'}) ==`);
  if (real) {
    // The double-only controls (forced sync states) are not available on a real instance.
    skip('forced sync states, conflicts and offline', 'these steps drive the test double; run without DESKTOP_BASE');
  }
  const control = (patch) => fetch(url + '/__double/sync', { method: 'POST', body: JSON.stringify(patch) }).then((r) => r.json());
  const calls = () => fetch(url + '/__double/log').then((r) => r.json());

  // A separate admin session on the real server, to prepare data.
  const serverCtx = await newContext(browser);
  const S = api(serverCtx, BASE);
  await S.post('/auth/login', { email: EMAIL, password: PASSWORD });

  const ctx = await newContext(browser, { deviceScaleFactor: 2 });
  if (real) await ctx.addCookies([{ name: 'memex_desktop', value: secret, url }]);
  const page = await ctx.newPage();
  watch(page, 'desktop');
  const step = (n) => page.locator(`[data-connect][data-step="${n}"]`);

  await test('onboarding: welcome, language, server address checks', async () => {
    await page.goto(url + '/');
    await page.waitForURL('**/connect');
    await step(1).waitFor();
    assert((await page.locator('html').getAttribute('data-theme')) === 'dark', 'dark by default');
    const other = LANG === 'en' ? 'fr' : 'en';
    await page.locator(`[data-lang=${other}]`).click();
    await eventually(async () => (await page.locator('html').getAttribute('lang')) === other, 'language choice applies at once');
    await page.locator(`[data-lang=${LANG}]`).click();
    await eventually(async () => (await page.locator('html').getAttribute('lang')) === LANG, 'and back');
    await shot(page, 'connect-1-welcome');
    await page.locator('[data-action=next]').click();
    await step(2).waitFor();
    // Which server comes first: nothing is assumed, and an address is only
    // asked for a self-hosted one.
    await page.locator('[data-mode=hosted]').waitFor();
    assert(await page.locator('[data-action=next]').isDisabled(), 'a choice is needed to continue');
    assert((await page.locator('input[name=server]').count()) === 0, 'no address field before the choice');
    await page.locator('[data-mode=self_hosted]').click();
    await page.fill('input[name=server]', 'two words');
    await page.locator('[data-action=next]').click();
    await page.locator('.form-error', { hasText: T.invalid }).waitFor();
    await page.fill('input[name=server]', 'http://192.168.1.50:8787');
    await page.locator('[data-notice=insecure]', { hasText: T.insecure }).waitFor();
    await shot(page, 'connect-2-server');
    // Unreachable: the connect call says so, and we are back on the address.
    await page.locator('[data-action=next]').click();
    await step(3).waitFor();
    await page.fill('input[name=email]', EMAIL);
    await page.fill('input[name=password]', PASSWORD);
    await page.locator('[data-action=connect]').click();
    await step(2).waitFor();
    await page.locator('.form-error').waitFor();
    // Not a Memex server: a desktop-specific code, shown with its message.
    // The test double knows this name; a real instance needs a server that
    // answers, so it gets a plain web server.
    let notMemex = 'https://not-memex.test';
    let plain = null;
    if (real) {
      plain = require('http').createServer((_, res) => res.end('hello'));
      await new Promise((done) => plain.listen(0, '127.0.0.1', done));
      notMemex = `http://127.0.0.1:${plain.address().port}`;
    }
    await page.fill('input[name=server]', notMemex);
    await page.locator('[data-action=next]').click();
    await page.locator('[data-action=connect]').click();
    await step(2).waitFor();
    // Shown in the interface language once the server-side catalog has the code.
    await page
      .locator('.form-error', { hasText: /does not answer like a Memex server|ne répond pas comme un serveur Memex/ })
      .waitFor();
    if (plain) plain.close();
  });

  await test('onboarding: "Hosted by OpenMemex" needs no address; "Self-hosted" asks for one', async () => {
    const hosted = (await (await ctx.request.get(url + '/api/v1/desktop/state')).json()).hosted_url;
    assert(hosted === BASE, 'the suite stands in for the official instance: ' + hosted);
    const host = new URL(hosted).host;
    const cards = page.locator('[data-choices=mode] .choice');
    assert((await cards.count()) === 3, 'two ways to name a server, and Local without one');
    await page.locator('[data-mode=hosted]').click();
    await page.locator('[data-mode=hosted]', { hasText: host }).waitFor();
    assert((await page.locator('input[name=server]').count()) === 0, 'nothing to type for the official instance');
    await shot(page, 'connect-2-mode');
    await page.locator('[data-action=next]').click();
    await step(3).waitFor();
    assert((await page.locator('[data-field=connect-server]').innerText()) === hosted, 'the sign-in names the instance');
    assert((await page.locator('[data-method=setup_key]').count()) === 0, 'nobody sets up the official instance');
    assert((await page.locator('[data-method=invitation]').count()) === 1, 'an invitation still works there');
    const signup = page.locator('[data-note=hosted-signup] [data-action=hosted-signup]');
    assert((await signup.getAttribute('href')) === `${hosted}/signup`, 'accounts are created on its sign-up page');
    assert(((await signup.getAttribute('rel')) || '').includes('external'), 'which opens outside the app');
    if (!real) {
      // The instance does not answer: said at once, on the same screen,
      // since there is no address to correct.
      await control({ hosted_down: true });
      await page.fill('input[name=email]', EMAIL);
      await page.fill('input[name=password]', PASSWORD);
      await page.locator('[data-action=connect]').click();
      await page.locator('.form-error', { hasText: T.hostedDown }).waitFor();
      await page.locator('.form-error', { hasText: host }).waitFor();
      await step(3).waitFor();
      await shot(page, 'connect-3-hosted-unreachable');
      await control({ hosted_down: false });
      consoleErrors.length = 0; // the refused connection logs its 503
      const last = (await calls()).filter((c) => c.call === 'connect').pop();
      assert(last.body.mode === 'hosted' && !('server_url' in last.body), 'the page sends the mode, never an address');
    }
    // Back to a self-hosted server: the address typed earlier is still there.
    await page.locator('[data-action=back]').click();
    await step(2).waitFor();
    await page.locator('[data-mode=self_hosted]').click();
    await page.locator('input[name=server]').waitFor();
    await page.locator('[data-action=next]').click();
    await step(3).waitFor();
    assert((await page.locator('[data-method=setup_key]').count()) === 1, 'a self-hosted server can be a new one');
    await page.locator('[data-action=back]').click();
    await step(2).waitFor();
  });

  await test('onboarding: an invitation link fills the server and the invitation', async () => {
    await page.fill('input[name=server]', `${BASE}/invite/AbC123_token-xyz`);
    await page.locator('[data-notice=invitation]').waitFor();
    await page.locator('[data-action=next]').click();
    await step(3).waitFor();
    assert((await page.locator('[data-method=invitation] input').isChecked()), 'the invitation method is selected');
    assert((await page.inputValue('input[name=invitation]')) === 'AbC123_token-xyz', 'the token is filled in');
    await page.locator('input[name=name]').waitFor();
    // Deep link: same result without typing.
    const p2 = await ctx.newPage();
    watch(p2, 'deep-link');
    await p2.goto(`${url}/connect?server=${encodeURIComponent(BASE)}&invitation=Tok_en-12345`);
    await p2.locator('[data-connect][data-step="3"]').waitFor();
    assert((await p2.inputValue('input[name=invitation]')) === 'Tok_en-12345', 'invitation from the link');
    await p2.close();
    unwatch(p2);
  });

  await test('onboarding: sign in, choose the folder, first sync, open', async () => {
    await page.locator('[data-method=password]').click();
    assert((await page.locator('input[name=invitation]').count()) === 0, 'only the fields of the chosen method');
    await page.fill('input[name=email]', EMAIL);
    await page.fill('input[name=password]', 'not the password');
    await shot(page, 'connect-3-signin');
    await page.locator('[data-action=connect]').click();
    await page.locator('.form-error', { hasText: T.wrong }).waitFor(); // translated server code
    await page.fill('input[name=password]', PASSWORD);
    await page.locator('[data-action=connect]').click();
    await step(4).waitFor();
    await page.locator('[data-folder]', { hasText: DEFAULT_FOLDER }).waitFor();
    await page.locator('[data-action=change-folder]').click();
    await page.fill('input[name=local_folder]', 'relative/path');
    await page.keyboard.press('Enter');
    await page.locator('.form-error').waitFor();
    await page.fill('input[name=local_folder]', NOTES_FOLDER);
    await page.keyboard.press('Enter');
    await page.locator('[data-folder]', { hasText: NOTES_FOLDER }).waitFor();
    await shot(page, 'connect-4-folder');
    await page.locator('[data-action=next]').click();
    await step(5).waitFor();
    const brain = page.locator(`[data-list=first-sync] [data-brain=${SLUG}]`);
    await brain.waitFor();
    await shot(page, 'connect-5-sync');
    await eventually(async () => (await brain.getAttribute('data-done')) === 'true', 'the first sync finishes', 15000);
    await page.locator('[data-action=open]').click();
    await page.waitForURL(`**/b/${SLUG}`);
    await row(page, 'Clients').waitFor();
    assert((await page.locator('.avatar-btn').count()) === 1, 'signed in without a login screen');
  });

  await test('spaces: the switcher names the space and its account; the settings say what they belong to', async () => {
    const state = await api(ctx, url).get('/desktop/state');
    assert(state.spaces.length === 1 && state.space === state.spaces[0].id, 'one space, the current one: ' + JSON.stringify(state.spaces));
    assert(state.notes_folder === NOTES_FOLDER, 'the notes folder is the one that was chosen: ' + state.notes_folder);
    assert(state.spaces[0].folder === `${NOTES_FOLDER}/${SPACE_FOLDER}`, 'the space has a folder of its own in it: ' + state.spaces[0].folder);
    const switcher = page.locator('.activity [data-action=spaces]');
    await switcher.waitFor();
    assert((await switcher.getAttribute('data-space')) === state.space, 'the switcher shows the current space');
    // The test server stands in for the official instance, hence the name.
    assert((await switcher.getAttribute('data-space-name')) === 'OpenMemex', 'named after its server: ' + await switcher.getAttribute('data-space-name'));
    await switcher.click();
    const item = page.locator(`.menu [data-space="${state.space}"]`);
    await item.waitFor();
    assert((await item.getAttribute('aria-checked')) === 'true', 'the current space is ticked');
    assert((await item.innerText()).includes(EMAIL), 'with its account: ' + await item.innerText());
    assert((await page.locator('.menu [data-action=add-space]').count()) === 1 && (await page.locator('.menu [data-action=remove-space]').count()) === 1, 'adding and removing a space are offered');
    await shot(page, 'spaces-menu');
    await page.keyboard.press('Escape');
    // Every page reached from here is about that space, and says so.
    for (const [screen, scope] of [['/settings/profile', 'space'], ['/settings/connected', 'space'], ['/admin/members', 'space'], ['/settings/appearance', 'device'], ['/settings/device', 'device']]) {
      await page.goto(url + screen);
      const note = page.locator(`[data-note=settings-scope][data-scope=${scope}]`);
      await note.waitFor();
      if (scope === 'space') assert((await note.innerText()).includes('OpenMemex') && (await note.innerText()).includes(EMAIL), `${screen} names the space and the account: ${await note.innerText()}`);
    }
    await page.goto(`${url}/b/${SLUG}`);
    await page.locator('.activity [data-action=spaces]').waitFor();
  });

  if (!real) {
    await test('sync status: footer, panel, sync now, open folder', async () => {
      const button = page.locator('.sync-btn');
      await button.waitFor();
      await eventually(async () => (await button.innerText()).includes(T.upToDate), 'idle after the first sync');
      await control({ brains: [{ slug: SLUG, pending: 3 }] });
      await eventually(async () => (await button.innerText()).includes(T.pending), 'pending changes arrive over the event stream');
      await button.click();
      const panel = page.locator('.dialog [data-sync-panel]');
      await panel.locator(`.sync-row[data-brain=${SLUG}]`, { hasText: T.pending }).waitFor();
      await shot(page, 'sync-panel');
      await panel.locator('[data-action=sync-now]').click();
      await eventually(async () => (await panel.locator(`.sync-row[data-brain=${SLUG}]`).innerText()).includes(T.upToDate), 'sync now empties the queue');
      await panel.locator('[data-action=open-folder]').click();
      await eventually(async () => (await calls()).some((c) => c.call === 'open-folder'), 'open folder reaches the device');
      assert((await calls()).some((c) => c.call === 'sync'), 'sync was requested');
      await page.keyboard.press('Escape');
    });

    await test('offline: banner, and server screens say "needs a connection" without toasts', async () => {
      await control({ offline: true });
      const button = page.locator('.sync-btn');
      await eventually(async () => (await button.getAttribute('data-sync')) === 'offline', 'the footer shows offline');
      await button.click();
      await page.locator('.dialog [data-notice=offline]', { hasText: T.offline }).waitFor();
      await shot(page, 'sync-offline');
      await page.keyboard.press('Escape');
      // Notes still open (they are local).
      await page.goto(`${url}/b/${SLUG}/${enc('Clients/Boulangerie Martin/brief.md')}`);
      await page.locator('h1.note-title').waitFor();
      for (const screen of ['/admin/members', '/admin/invitations', '/settings/connected', '/admin/audit']) {
        await page.goto(url + screen);
        await page.locator('[data-notice=needs-connection]', { hasText: T.needs }).waitFor();
        await sleep(300);
        assert((await page.locator('.toast.error').count()) === 0, `no error toast on ${screen}`);
      }
      await shot(page, 'needs-connection');
      await control({ offline: false });
      await page.goto(url + '/admin/members');
      await page.locator('[data-table=members] tbody tr').first().waitFor();
      assert((await page.locator('[data-notice=needs-connection]').count()) === 0, 'back online: the notice is gone');
    });

    await test('conflicts: side-by-side diff, keep mine / keep theirs / keep both', async () => {
      const make = async (name) => {
        const path = `Clients/${name}.md`;
        const copy = `Clients/${name} (conflict).md`;
        await S.write(SLUG, path, `# ${name}\n\nRendez-vous lundi matin avec le client pour dire bonjour.\nLigne commune.\n`);
        await S.write(SLUG, copy, `# ${name}\n\nRendez-vous lundi matin avec le client pour dire bonsoir.\nLigne commune.\n`);
        return { path, conflict_path: copy };
      };
      const [a, b, c] = [await make('conflit-a'), await make('conflit-b'), await make('conflit-c')];
      await control({ brains: [{ slug: SLUG, conflicts: [a, b, c] }] });
      await page.goto(`${url}/b/${SLUG}`);
      const button = page.locator('.sync-btn');
      await eventually(async () => (await button.getAttribute('data-sync') || '').startsWith('conflicts'), 'the footer shows conflicts');
      const openConflict = async (conflict) => {
        if (!(await page.locator('.dialog [data-sync-panel]').count())) await button.click();
        await page.locator(`[data-list=conflicts] [data-conflict="${conflict.path}"]`).click();
        await page.locator('[data-conflict-dialog] .diff-pair').first().waitFor();
      };
      // Keep mine: the note takes my text, the copy goes.
      await openConflict(a);
      const dialog = page.locator('[data-conflict-dialog]');
      assert((await dialog.locator('.del .w').allInnerTexts()).join(' ').includes('bonjour'), 'their words are marked');
      assert((await dialog.locator('.add .w').allInnerTexts()).join(' ').includes('bonsoir'), 'my words are marked');
      await shot(page, 'conflict');
      await dialog.locator('[data-action=keep-mine]').click();
      await eventually(async () => (await S.read(SLUG, a.path)).includes('bonsoir'), 'my version is now the note');
      await eventually(async () => (await S.raw(`/brains/${SLUG}/files/${enc(a.conflict_path)}`)).status() === 404, 'the copy is deleted');
      await eventually(async () => (await page.locator(`[data-conflict="${a.path}"]`).count()) === 0, 'the conflict leaves the list');
      // Keep theirs: only the copy goes.
      await openConflict(b);
      await dialog.locator('[data-action=keep-theirs]').click();
      await eventually(async () => (await S.raw(`/brains/${SLUG}/files/${enc(b.conflict_path)}`)).status() === 404, 'the copy is deleted');
      assert((await S.read(SLUG, b.path)).includes('bonjour'), 'the server version stays');
      // Keep both: the copy becomes an ordinary note.
      await eventually(async () => (await page.locator(`[data-conflict="${b.path}"]`).count()) === 0, 'second conflict resolved');
      await openConflict(c);
      await dialog.locator('[data-action=keep-both]').click();
      const kept = `Clients/conflit-c (${T.copy}).md`;
      await eventually(async () => (await S.raw(`/brains/${SLUG}/files/${enc(kept)}`)).status() === 200, 'the copy is kept under a plain name');
      assert((await S.read(SLUG, c.path)).includes('bonjour') && (await S.read(SLUG, kept)).includes('bonsoir'), 'both versions exist');
      await eventually(async () => (await button.innerText()).includes(T.upToDate), 'no conflict left');
      for (const f of [a.path, b.path, c.path, kept]) await S.del(`/brains/${SLUG}/files/${enc(f)}`);
    });
  }

  await test('connected AIs: the address to give an AI is the server, not the local instance', async () => {
    await page.goto(url + '/settings/connected');
    const field = page.locator('.copy-field input');
    await field.waitFor();
    assert((await field.inputValue()) === `${BASE}/mcp`, `MCP address: ${await field.inputValue()}`);
  });

  await test('this device: details; without a shell there is no update button and the path is typed', async () => {
    await page.goto(url + '/settings/device');
    const panel = page.locator('[data-panel=device]');
    await panel.locator('[data-field=server]').waitFor();
    if (!real) {
      assert((await panel.locator('[data-field=server]').innerText()) === BASE, 'server address');
      assert((await panel.locator('[data-field=folder]').innerText()) === NOTES_FOLDER, 'local folder');
    }
    const spaces = page.locator('[data-panel=spaces] [data-table=spaces] tbody tr');
    assert((await spaces.count()) === 1 && (await spaces.first().getAttribute('data-current')) === 'true', 'the spaces of the device are listed, the current one marked');
    assert((await spaces.first().locator('[data-field=space-folder]').innerText()) === `${NOTES_FOLDER}/${SPACE_FOLDER}`, 'each with the folder of its brains');
    assert((await page.locator('[data-panel=spaces] [data-action=add-space]').count()) === 1, 'and a way to add one');
    assert((await page.locator('[data-action=check-updates]').count()) === 0, 'no update button outside the shell');
    await page.locator('[data-panel=sync] [data-sync-panel]').waitFor();
    await shot(page, 'device');
    // No native picker in a browser: "Change…" falls back to a typed path.
    await panel.locator('[data-action=change-folder]').click();
    await panel.locator('input[name=local_folder]').waitFor();
    await page.keyboard.press('Escape');
  });

  const invoked = (p) => p.evaluate(() => window.__invoked);
  const inShell = async (config, viewport) => {
    const p = await ctx.newPage();
    watch(p, 'shell');
    if (viewport) await p.setViewportSize(viewport);
    await p.addInitScript(shellStub, config);
    return p;
  };

  await test('shell: app_info at startup, open folder reveals, folder picker, update check, external links', async () => {
    const shell = await inShell({ info: DESKTOP_INFO, pick: '/Users/demo/Chosen', update: { available: true, version: '1.3.0', notes: 'x' } });
    await shell.goto(url + '/settings/device');
    const panel = shell.locator('[data-panel=device]');
    await eventually(async () => (await panel.locator('[data-field=version]').innerText()) === '1.2.3', 'the version comes from app_info');
    assert((await invoked(shell)).filter((c) => c[0] === 'app_info').length === 1, 'app_info is asked once');
    if (!real) {
      // Open folder: the instance says where, the shell reveals it.
      await shell.locator('[data-panel=sync] [data-action=open-folder]').click();
      await eventually(async () => (await invoked(shell)).some((c) => c[0] === 'reveal_path' && c[1].path === `${NOTES_FOLDER}/${SPACE_FOLDER}`), 'reveal_path gets the folder of the space');
      await shell.locator(`[data-panel=sync] .sync-row[data-brain=${SLUG}] [data-action=open-brain-folder]`).click();
      await eventually(async () => (await invoked(shell)).some((c) => c[0] === 'reveal_path' && c[1].path === `${NOTES_FOLDER}/${SPACE_FOLDER}/${SLUG}`), 'and the path of one brain');
      // Choose folder: the native dialog, then the setting.
      await panel.locator('[data-action=change-folder]').click();
      await eventually(async () => (await panel.locator('[data-field=folder]').innerText()) === '/Users/demo/Chosen', 'the picked folder is saved and shown');
      assert((await invoked(shell)).some((c) => c[0] === 'pick_folder'), 'pick_folder was called');
      assert((await calls()).some((c) => c.call === 'settings' && c.body.local_folder === '/Users/demo/Chosen'), 'the pick reaches /desktop/settings');
      assert((await panel.locator('input[name=local_folder]').count()) === 0, 'no typed field when the picker exists');
    }
    // Update check: the answer is shown inline.
    await panel.locator('[data-action=check-updates]').click();
    await panel.locator('[data-update=ui-device-update-available]', { hasText: '1.3.0' }).waitFor();
    assert((await panel.locator('[data-note=store-updates]').count()) === 0, 'no store note when the app updates itself');
    await shot(shell, 'device-shell');
    // Links that leave the app go through the shell.
    await S.write(SLUG, 'Clients/liens.md', '# Liens\n\n[Site externe](https://example.org/page)\n');
    await shell.goto(`${url}/b/${SLUG}/Clients/liens.md`);
    if (await shell.locator('.cm-content').count()) await shell.locator('[data-action=toggle-edit]').click();
    await shell.locator('.md a.external').click();
    await eventually(async () => (await invoked(shell)).some((c) => c[0] === 'open_external' && c[1].url === 'https://example.org/page'), 'external links are handed to the shell');
    assert(new URL(shell.url()).pathname.endsWith('liens.md') && (await ctx.pages()).length === 2, 'the app window did not navigate or open a tab');
    // So do "Report a bug" and "Suggest an idea", with what the shell says of itself.
    const repository = 'https://github.com/mlafraise/memex/issues/new';
    for (const [action, expected] of [
      ['report-bug', `${repository}?template=bug.yml&version=1.2.3&platform=macos%20aarch64%20app`],
      ['suggest-idea', `${repository}?template=idea.yml`],
    ]) {
      const link = shell.locator(`.menu [data-action=${action}]`);
      if (!(await link.isVisible())) await shell.click('.avatar-btn');
      await link.click();
      await eventually(async () => (await invoked(shell)).some((c) => c[0] === 'open_external' && c[1].url === expected), `${action} is handed to the shell: ${expected}`);
    }
    assert(new URL(shell.url()).pathname.endsWith('liens.md') && (await ctx.pages()).length === 2, 'feedback links did not navigate or open a tab either');
    await S.del(`/brains/${SLUG}/files/Clients/liens.md`);
    await shell.close();
    unwatch(shell);
    // "Up to date", and a canceled picker changes nothing.
    const quiet = await inShell({ info: DESKTOP_INFO, pick: null, update: { available: false } });
    await quiet.goto(url + '/settings/device');
    await quiet.locator('[data-action=check-updates]').click();
    await quiet.locator('[data-update=ui-device-up-to-date]').waitFor();
    const before = await quiet.locator('[data-field=folder]').innerText();
    await quiet.locator('[data-panel=device] [data-action=change-folder]').click();
    await sleep(300);
    assert((await quiet.locator('[data-field=folder]').innerText()) === before && (await quiet.locator('input[name=local_folder]').count()) === 0, 'canceling the picker changes nothing');
    await quiet.close();
    unwatch(quiet);
  });

  if (real) {
    await test('import: a folder of this computer becomes a brain of the space, and is left as it was', async () => {
      const fs = require('fs');
      const path = require('path');
      const source = path.join(process.env.WORK, 'import-source', 'Old notes');
      const files = {
        'Start.md': '# Start\n\nSee [[Plans/Which one?]].\n',
        'Plans/Which one?.md': '# Which one?\n\nThe narwhal option.\n',
        '.obsidian/app.json': '{}',
      };
      for (const [name, body] of Object.entries(files)) {
        fs.mkdirSync(path.dirname(path.join(source, name)), { recursive: true });
        fs.writeFileSync(path.join(source, name), body);
      }
      const form = page.locator('[data-form=import]');
      const report = page.locator('[data-import=report]');
      await page.goto(`${url}/b/${SLUG}`);
      await page.locator('.brain-switch').click();
      await page.locator('.menu [data-action=import]').click();
      await form.waitFor();
      // The app reads the disk itself: no file is sent by the page.
      assert((await form.locator('input[type=file]').count()) === 0, 'no upload fields in the app');
      assert((await form.locator('[data-action=import-pick-folder]').count()) === 0, 'without a shell the path is typed');
      await page.locator('input[name=import-to][value=new]').check();
      await page.fill('input[name=import-path]', 'Old notes');
      await page.locator('[data-action=import-start]').click();
      await form.locator('.form-error').waitFor(); // a folder is named by its full path
      await page.fill('input[name=import-path]', source);
      await page.locator('[data-action=import-start]').click();
      await report.waitFor();
      assert((await report.getAttribute('data-state')) === 'done', 'the import went to its end');
      assert((await report.locator('[data-import=imported]').getAttribute('data-count')) === '2', 'both notes came in');
      assert((await report.locator('[data-import=renamed]').getAttribute('data-count')) === '1', 'one under a clean name');
      await shot(page, 'import-desktop-report');
      await page.locator('[data-action=import-open]').click();
      const brain = (await api(ctx, url).get('/brains')).brains.find((b) => b.name === 'Old notes');
      assert(brain, 'the brain is listed in the app');
      await page.waitForURL(`**/b/${brain.slug}`);
      await row(page, 'Start.md').waitFor();
      // On this computer, in the folder of the space.
      const local = path.join(NOTES_FOLDER, SPACE_FOLDER, brain.slug);
      assert(fs.readFileSync(path.join(local, 'Plans/Which one-.md'), 'utf8') === files['Plans/Which one?.md'], 'the note is in the folder of the space');
      assert(fs.readFileSync(path.join(local, 'Start.md'), 'utf8') === '# Start\n\nSee [[Plans/Which one-]].\n', 'its link follows the new name');
      assert(!fs.existsSync(path.join(local, '.obsidian')), 'hidden folders stay out');
      // The original was copied, not moved or changed.
      for (const [name, body] of Object.entries(files)) assert(fs.readFileSync(path.join(source, name), 'utf8') === body, `${name} is untouched`);
      // And it reaches the server, under the account of the space.
      await eventually(async () => (await S.get('/brains')).brains.some((b) => b.slug === brain.slug), 'the brain exists on the server');
      await eventually(async () => (await S.raw(`/brains/${brain.slug}/files/${enc('Plans/Which one-.md')}`)).status() === 200, 'its notes are sent to the server', 20000);
      assert((await S.read(brain.slug, 'Start.md')) === '# Start\n\nSee [[Plans/Which one-]].\n', 'same text on the server');

      // In the app window, the system's dialog names the folder.
      const shell = await inShell({ info: DESKTOP_INFO, pick: source });
      await shell.goto(`${url}/b/${SLUG}`);
      await shell.locator('.brain-switch').click();
      await shell.locator('.menu [data-action=import]').click();
      await shell.locator('[data-form=import] [data-action=import-pick-folder]').click();
      await eventually(async () => (await shell.inputValue('input[name=import-path]')) === source, 'the picked folder fills the path');
      assert((await invoked(shell)).some((c) => c[0] === 'pick_folder'), 'pick_folder was called');
      await shell.close();
      unwatch(shell);
      // The steps that follow expect the one brain of the main suite.
      await S.del(`/brains/${brain.slug}`);
      await eventually(async () => !(await api(ctx, url).get('/brains')).brains.some((b) => b.slug === brain.slug), 'the brain leaves the app once deleted on the server', 20000);
      await page.goto(`${url}/b/${SLUG}`);
      await row(page, 'Clients').waitFor();
    });
  }

  await test('shell on a phone: no folder controls, store updates, files saved through the shell', async () => {
    const size = { width: 390, height: 844 };
    const phone = await inShell({ info: { ...PHONE_INFO, save_file: true } }, size);
    await phone.goto(url + '/settings/device');
    const panel = phone.locator('[data-panel=device]');
    await panel.locator('[data-note=store-updates]').waitFor();
    assert((await panel.locator('[data-action=check-updates]').count()) === 0, 'no update check when a store updates the app');
    assert((await panel.locator('[data-field=folder], [data-action=change-folder]').count()) === 0, 'no local-folder controls on a phone');
    await phone.locator('[data-panel=sync] [data-sync-panel]').waitFor();
    assert((await phone.locator('[data-action=open-folder], [data-action=open-brain-folder]').count()) === 0, 'no "Open folder" on a phone');
    await shot(phone, 'mobile-device-app');
    // The sync dot of the Home header leads here.
    await phone.goto(`${url}/b/${SLUG}`);
    await phone.locator('[data-sync-dot]').click();
    await phone.waitForURL('**/settings/device');
    // Attachments: viewable ones inline, saving through `save_file`.
    await S.write(SLUG, 'Clients/archive.zip', 'PK-not-really-a-zip');
    await phone.goto(`${url}/b/${SLUG}/Clients/logo.png`);
    await phone.locator('.viewer-media img').waitFor();
    assert((await phone.locator('a[download]').count()) === 0, 'no download link in a mobile web view');
    await phone.goto(`${url}/b/${SLUG}/Clients/archive.zip`);
    await phone.locator('.download-card [data-action=save-file]').click();
    await eventually(async () => (await invoked(phone)).some((c) => c[0] === 'save_file' && c[1].name === 'archive.zip'
      && c[1].url === `${url}/api/v1/brains/${SLUG}/files/Clients/archive.zip?download=1`), 'save_file gets the absolute URL and the name');
    await phone.close();
    unwatch(phone);
    // A shell without `save_file`: the action is not offered at all.
    const plain = await inShell({ info: PHONE_INFO }, size);
    await plain.goto(`${url}/b/${SLUG}/Clients/archive.zip`);
    await plain.locator('.download-card').waitFor();
    assert((await plain.locator('[data-action=save-file], a[download]').count()) === 0, 'no download action without save_file');
    await S.del(`/brains/${SLUG}/files/Clients/archive.zip`);
    await plain.close();
    unwatch(plain);
  });

  await test('phone: onboarding and sync status at phone size', async () => {
    const phone = await newContext(browser, { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, storageState: await ctx.storageState() });
    const mp = await phone.newPage();
    watch(mp, 'phone');
    await mp.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
    await mp.goto(url + '/settings/more');
    await mp.locator('[data-list=settings] a[href="/settings/device"]').tap();
    await mp.locator('[data-panel=sync] [data-sync-panel]').waitFor();
    assert(await mp.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'fits the screen');
    await shot(mp, 'mobile-device');
    await phone.close();
    unwatch(mp);
  });

  await test('sign out keeps the space; removing it says what happens to the files, then onboarding', async () => {
    const D = api(ctx, url);
    const space = (await D.get('/desktop/state')).space;
    await page.goto(url + '/settings/device');
    await page.locator('[data-action=disconnect]').click();
    // Signing out deletes nothing and offers no way to: the space stays.
    assert((await page.locator('input[name=remove_local_data]').count()) === 0, 'signing out never deletes notes');
    await page.locator('[data-note=disconnect-keeps]').waitFor();
    await page.locator('[data-action=disconnect-confirm]').click();
    // The address is watched rather than a navigation awaited: the app
    // reloads here, and a navigation replaced by another one makes
    // waitForURL fail with net::ERR_ABORTED.
    await page.waitForFunction(() => location.pathname.endsWith('/connect'));
    const again = page.locator('[data-notice=sign-in-again]');
    await again.waitFor();
    assert((await again.getAttribute('data-space')) === space, 'the space is still there, asking for its account');
    assert((await again.innerText()).includes(EMAIL), 'and names it: ' + await again.innerText());
    assert((await page.locator('[data-choices=mode], [data-method=invitation], [data-action=back]').count()) === 0, 'no other server and no other way in: this is the sign-in of that space');
    assert((await page.inputValue('input[name=email]')) === EMAIL, 'the address is filled in');
    let state = await D.get('/desktop/state');
    assert(state.spaces.length === 1 && !state.spaces[0].connected && !state.connected, 'signed out, not removed: ' + JSON.stringify(state.spaces));
    await shot(page, 'space-sign-in-again');
    // Another account is refused here: the notes of the space are not its own.
    if (!real) {
      const last = (await calls()).filter((c) => c.call === 'disconnect').pop();
      assert(last && last.body.space === space && last.body.remove_local_data === false, 'the sign-out names its space and removes nothing');
    }
    // The same account signs in again: the space is back as it was.
    await page.fill('input[name=password]', PASSWORD);
    await page.locator('[data-action=connect]').click();
    await page.waitForFunction((slug) => location.pathname.endsWith('/b/' + slug), SLUG);
    state = await D.get('/desktop/state');
    assert(state.spaces.length === 1 && state.space === space && state.connected, 'the same space, signed in again');
    if (!real) {
      const last = (await calls()).filter((c) => c.call === 'connect').pop();
      assert(last.body.space === space, 'the sign-in names the space it is for');
    }
    // Removing the space: the dialog says where the files go before anything is done.
    await page.locator('.activity [data-action=spaces]').click();
    await page.locator('.menu [data-action=remove-space]').click();
    const form = page.locator('[data-form=remove-space]');
    await form.waitFor();
    const said = await form.innerText();
    assert(said.includes(state.notes_folder) && /removed/.test(said), 'the dialog names the folder the notes are moved to: ' + said);
    assert(T.neverDeleted.test(said), 'and says that no note is deleted: ' + said);
    await shot(page, 'space-remove');
    await form.locator('[data-action=remove-space-confirm]').click();
    await page.waitForURL('**/connect');
    await page.locator('[data-connect][data-step="1"]').waitFor();
    state = await D.get('/desktop/state');
    assert(state.spaces.length === 0 && state.space === null, 'no space left: ' + JSON.stringify(state.spaces));
    if (!real) {
      const last = (await calls()).filter((c) => c.call === 'spaces/remove').pop();
      assert(last && last.body.space === space, 'the removal names its space');
    }
    // Onboarding at phone size.
    const phone = await newContext(browser, { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
    if (real) await phone.addCookies([{ name: 'memex_desktop', value: secret, url }]);
    const mp = await phone.newPage();
    watch(mp, 'phone-onboarding');
    await mp.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
    await mp.goto(url + '/');
    await mp.locator('[data-connect][data-step="1"]').waitFor();
    assert(await mp.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'onboarding fits a phone');
    await mp.locator('[data-action=next]').tap();
    await mp.locator('[data-mode=hosted]').waitFor();
    assert(await mp.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'the choice of a server fits a phone');
    await mp.locator('[data-mode=self_hosted]').tap();
    await mp.locator('input[name=server]').waitFor();
    await shot(mp, 'mobile-connect');
    await phone.close();
    unwatch(mp);
    assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
  });

  if (!real) {
    await test('onboarding inside the shell: no folder step on a phone, native picker on a desktop', async () => {
      const phone = await inShell({ info: PHONE_INFO }, { width: 390, height: 844 });
      await phone.goto(`${url}/connect?server=${encodeURIComponent(BASE)}`);
      await phone.locator('[data-connect][data-step="2"] [data-action=next]').click();
      await phone.fill('input[name=email]', EMAIL);
      await phone.fill('input[name=password]', PASSWORD);
      await phone.locator('[data-action=connect]').click();
      await phone.locator('[data-connect][data-step="5"]').waitFor(); // straight to the first sync
      assert((await phone.locator('[data-folder]').count()) === 0, 'no folder to choose on a phone');
      await phone.close();
      unwatch(phone);
      // The space of the phone leaves the device: the next one starts from nothing.
      await fetch(url + '/api/v1/desktop/disconnect', { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{"remove_local_data":true}' });
      const desk = await inShell({ info: DESKTOP_INFO, pick: '/Users/demo/Picked' });
      await desk.goto(`${url}/connect?server=${encodeURIComponent(BASE)}`);
      await desk.locator('[data-connect][data-step="2"] [data-action=next]').click();
      await desk.fill('input[name=email]', EMAIL);
      await desk.fill('input[name=password]', PASSWORD);
      await desk.locator('[data-action=connect]').click();
      await desk.locator('[data-connect][data-step="4"]').waitFor();
      await desk.locator('[data-action=change-folder]').click();
      await desk.locator('[data-folder]', { hasText: '/Users/demo/Picked' }).waitFor();
      assert((await desk.locator('input[name=local_folder]').count()) === 0, 'the picker replaces the typed path');
      await desk.close();
      unwatch(desk);
    });

  }

  await test('change server: with its space removed, "Hosted by OpenMemex" links the device without an address', async () => {
    const D = api(ctx, url);
    await D.post('/desktop/disconnect', { remove_local_data: true });
    await page.goto(url + '/');
    await page.waitForURL('**/connect');
    await step(1).waitFor();
    await page.locator('[data-action=next]').click();
    await step(2).waitFor();
    await page.locator('[data-mode=hosted]').click();
    await page.locator('[data-action=next]').click();
    await step(3).waitFor();
    await page.fill('input[name=email]', EMAIL);
    await page.fill('input[name=password]', PASSWORD);
    await page.locator('[data-action=connect]').click();
    await step(4).waitFor();
    const state = await D.get('/desktop/state');
    assert(state.connected && state.mode === 'hosted' && state.server_url === BASE, 'linked to the official instance: ' + JSON.stringify([state.mode, state.server_url]));
    if (!real) {
      const last = (await calls()).filter((c) => c.call === 'connect').pop();
      assert(last.body.mode === 'hosted' && !('server_url' in last.body), 'nothing was typed or sent as an address');
    }
    await page.goto(url + '/settings/device');
    const panel = page.locator('[data-panel=device]');
    await panel.locator('[data-field=mode][data-mode=hosted]').waitFor();
    assert((await panel.locator('[data-field=server]').innerText()) === BASE, 'the device names its server');
    await page.locator('[data-note=change-server]').waitFor();
    await shot(page, 'device-hosted');
    assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
  });

  if (!real) {
    await test('delete my account: typed e-mail, password, last-administrator rule, then onboarding', async () => {
      await page.goto(url + '/settings/profile');
      await page.locator('[data-panel=delete-account] [data-action=delete-account]').click();
      const form = page.locator('[data-form=delete-account]');
      const confirm = form.locator('[data-action=delete-account-confirm]');
      await page.fill('input[name=delete-password]', 'not the password');
      assert(await confirm.isDisabled(), 'the e-mail must be typed');
      await page.fill('input[name=confirm-email]', EMAIL);
      await shot(page, 'delete-account');
      await confirm.click();
      await form.locator('.form-error', { hasText: T.wrong }).waitFor();
      await control({ last_admin: true });
      await page.fill('input[name=delete-password]', PASSWORD);
      await confirm.click();
      await form.locator('.form-error', { hasText: T.lastAdmin }).waitFor();
      await control({ last_admin: false });
      await confirm.click();
      await page.waitForURL('**/connect');
      // The account is gone; its space stays until it is removed, with the
      // notes it has on this device.
      await page.locator('[data-notice=sign-in-again]').waitFor();
      await page.locator('[data-list=spaces] [data-action=remove-space]').click();
      await page.locator('[data-form=remove-space] [data-action=remove-space-confirm]').click();
      await page.locator('[data-connect][data-step="1"]').waitFor();
      assert((await calls()).filter((c) => c.call === 'delete-account').length === 3, 'three attempts reached the instance');
      assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
    });
  }

  await browser.close();
  if (local) local.close();
  process.exit(finish());
})().catch((e) => { console.error(e); process.exit(1); });
