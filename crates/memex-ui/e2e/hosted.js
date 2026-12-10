// End-to-end suite of hosted mode: open registration with a confirmed
// e-mail address, quotas, sharing by e-mail between people who cannot see
// each other, and the "Help & feedback" links.
//
// Started by run.sh against a server of its own (BASE, SETUP_KEY): opening
// sign-ups changes what members see of each other, which the other suites
// do not expect. E-mail is "sent" through a Resend channel whose API
// address points at a listener of this script.
'use strict';
const { chromium } = require('playwright');
const { suite, assert, eventually, sleep, listen, LANG, PASSWORD } = require('./lib');

const BASE = process.env.BASE;
const KEY = process.env.SETUP_KEY;
const EMAIL = 'admin.hosted@example.org';
const REPOSITORY = 'https://github.com/mlafraise/memex';
const T = {
  en: {
    needsEmail: 'need an e-mail channel', signupTitle: 'Create your account', inbox: 'Check your inbox',
    unverified: 'Confirm your e-mail address first', confirmed: 'is confirmed', noBrain: 'No brain yet',
    newBrain: 'New brain', quotaBrains: 'number of brains your account may own', of: '1 of 1',
    toldByMail: 'is told by e-mail', waiting: 'Waiting for an account', help: 'Help & feedback', private: 'Private',
  },
  fr: {
    needsEmail: 'besoin d’un canal e-mail', signupTitle: 'Crée ton compte', inbox: 'Regarde ta boîte de réception',
    unverified: 'Confirme d\'abord ton adresse e-mail', confirmed: 'est confirmée', noBrain: 'Pas encore de brain',
    newBrain: 'Nouveau brain', quotaBrains: 'nombre de brains que ton compte peut posséder', of: '1 sur 1',
    toldByMail: 'reçoit un e-mail', waiting: 'En attente d’un compte', help: 'Aide et retours', private: 'Privé',
  },
}[LANG];

(async () => {
  const browser = await chromium.launch();
  const { test, watch, newContext, api, shot, finish, pages, consoleErrors } = suite('hosted', BASE);
  console.log(`== hosted suite on ${BASE} ==`);

  // The mailbox: everything the server hands to its e-mail provider.
  const mails = [];
  const provider = await listen((req, res) => {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      try { mails.push(JSON.parse(body)); } catch (_) {}
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end('{"id":"e2e"}');
    });
  });
  // The next message for an address, among those that arrived after `from`.
  const mailFor = (to, from = 0) =>
    eventually(() => mails.slice(from).find((m) => m.to[0] === to), `an e-mail for ${to}`);
  const linkIn = (mail, page) => {
    const found = mail.text.match(new RegExp(`https?://[^\\s]+(/${page}[^\\s]*)`));
    assert(found, `a /${page} link in: ${mail.text}`);
    return found[1];
  };

  const adminCtx = await newContext(browser);
  const A = api(adminCtx);
  await A.post('/auth/bootstrap', { key: KEY, email: EMAIL, name: 'Admin Hosted', password: PASSWORD });
  const admin = await adminCtx.newPage();
  watch(admin, 'admin');
  await admin.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);

  const visitor = async (tag) => {
    const ctx = await newContext(browser);
    const page = await ctx.newPage();
    watch(page, tag);
    return { ctx, page, api: api(ctx) };
  };
  const signUpForm = async (page, name, email, { tick = true } = {}) => {
    await page.locator('[data-form=signup]').waitFor();
    await page.fill('input[name=name]', name);
    if (email) await page.fill('input[name=email]', email);
    await page.fill('input[name=password]', PASSWORD);
    if (tick) await page.check('input[name=accept_terms]');
    await page.click('[data-form=signup] button[type=submit]');
  };
  const signIn = async (page, email) => {
    await page.goto(BASE + '/login');
    await page.fill('input[name=email]', email);
    await page.fill('input[name=password]', PASSWORD);
    await page.click('button[type=submit]');
  };

  const ZOE = 'zoe.hosted@example.org';
  const KIM = 'kim.hosted@example.org';
  const YAN = 'yan.hosted@example.org';
  let zoe, slug;

  await test('admin: sign-ups cannot open without an e-mail channel; then open, with limits and legal links', async () => {
    assert((await (await A.raw('/status')).json()).registration === undefined, 'sign-ups are closed by default');
    const closed = await visitor('closed');
    await closed.page.goto(BASE + '/login');
    await closed.page.locator('button[type=submit]').waitFor();
    assert((await closed.page.locator('[data-action=signup]').count()) === 0, 'no sign-up link on a closed instance');
    await closed.page.goto(BASE + '/signup');
    await closed.page.locator('[data-screen=signup-closed]').waitFor();
    await closed.ctx.close();
    pages.splice(pages.indexOf(closed.page), 1);

    await admin.goto(`${BASE}/admin/settings`);
    const form = admin.locator('[data-form=hosting]');
    await form.locator('select[name=registration]').waitFor();
    await form.locator('[data-note=needs-email]', { hasText: T.needsEmail }).waitFor();
    await form.locator('select[name=registration]').selectOption('open');
    await form.locator('button[type=submit]').click();
    await form.locator('.form-error').waitFor();
    assert((await A.get('/admin/settings')).registration === 'closed', 'still closed');
    consoleErrors.length = 0; // the refusal logs its 409

    await A.post('/admin/notify/channels', {
      kind: 'resend', name: 'E2E mail',
      config: { api_key: 're_e2e', from: 'Memex <memex@example.org>', api_base: `http://127.0.0.1:${provider.port}` },
    });
    await admin.reload();
    await form.locator('select[name=registration]').waitFor();
    assert((await form.locator('[data-note=needs-email]').count()) === 0, 'the notice goes once a channel exists');
    await form.locator('select[name=registration]').selectOption('open');
    await form.locator('input[name=max_brains_per_member]').fill('1');
    await form.locator('input[name=max_storage_mb_per_member]').fill('1');
    await form.locator('input[name=terms_url]').fill('https://example.org/terms');
    await form.locator('input[name=privacy_url]').fill('https://example.org/privacy');
    await form.locator('button[type=submit]').click();
    await eventually(async () => (await A.get('/admin/settings')).registration === 'open', 'sign-ups are open');
    const s = await A.get('/admin/settings');
    assert(s.max_brains_per_member === 1 && s.max_storage_mb_per_member === 1 && s.max_accounts === 0, 'limits saved: ' + JSON.stringify(s));
    assert(s.terms_url === 'https://example.org/terms' && s.allow_member_brains === true, 'links saved, members may own brains');
    await shot(admin, 'admin-hosting');
  });

  await test('sign-up: form, confirmation link by e-mail, then sign in', async () => {
    zoe = await visitor('zoe');
    const page = zoe.page;
    await page.goto(BASE + '/login');
    await page.locator('[data-action=signup]').click();
    await page.waitForURL('**/signup');
    await page.locator('h1', { hasText: T.signupTitle }).waitFor();
    // The password can be shown, the trap field cannot be seen or reached.
    await page.fill('input[name=password]', PASSWORD);
    await page.locator('[data-form=signup] [data-action=toggle-password]').click();
    assert((await page.locator('input[name=password]').getAttribute('type')) === 'text', 'the password can be shown');
    const trap = await page.locator('.sr-only:has(input[name=website])').boundingBox();
    assert(trap && trap.width <= 1 && trap.height <= 1, 'the trap field is clipped out of sight');
    assert((await page.locator('input[name=website]').getAttribute('tabindex')) === '-1', 'nor reachable with the keyboard');
    assert((await page.locator('[data-link=terms]').getAttribute('href')) === 'https://example.org/terms', 'the terms are linked');
    assert((await page.locator('[data-link=privacy]').getAttribute('href')) === 'https://example.org/privacy', 'and the privacy policy');
    // Without the box ticked nothing is sent.
    await signUpForm(page, 'Zoé Hosted', ZOE, { tick: false });
    await sleep(300);
    assert((await page.locator('[data-screen=signup-sent]').count()) === 0 && mails.length === 0, 'the box is required');
    await signUpForm(page, 'Zoé Hosted', ZOE);
    await page.locator('[data-screen=signup-sent]', { hasText: ZOE }).waitFor();
    await page.locator('h1', { hasText: T.inbox }).waitFor();
    await shot(page, 'signup-sent');

    // The password alone does not open the account.
    await signIn(page, ZOE);
    await page.locator('.form-error', { hasText: T.unverified }).waitFor();
    consoleErrors.length = 0; // the refused sign-in logs its 403
    const first = linkIn(await mailFor(ZOE), 'verify-email');
    // "Send the link again" sends a new one and kills the first.
    const before = mails.length;
    await page.locator('[data-action=resend-verification]').click();
    await page.locator('.notice').waitFor();
    const link = linkIn(await mailFor(ZOE, before), 'verify-email');
    assert(link !== first, 'a new link');
    await page.goto(BASE + first);
    await page.fill('[data-screen=verify] input[name=password]', PASSWORD);
    await page.locator('[data-action=confirm-email]').click();
    await page.locator('[data-screen=verify-failed]').waitFor();
    consoleErrors.length = 0; // the dead link logs its 404
    // Opening the link confirms nothing: that takes the button.
    await page.goto(BASE + link);
    await page.locator('[data-screen=verify]').waitFor();
    await page.waitForLoadState('networkidle');
    const early = await zoe.ctx.request.post(BASE + '/api/v1/auth/login', { data: { email: ZOE, password: PASSWORD } });
    assert(early.status() === 403, 'a link that was only opened confirms nothing');
    consoleErrors.length = 0;
    // The link takes the password typed at sign-up; a wrong one leaves
    // the page, and the link, as they were.
    await page.fill('[data-screen=verify] input[name=password]', 'not-the-password');
    await page.locator('[data-action=confirm-email]').click();
    await page.locator('[data-screen=verify] .form-error').waitFor();
    const wrong = await zoe.ctx.request.post(BASE + '/api/v1/auth/login', { data: { email: ZOE, password: PASSWORD } });
    assert(wrong.status() === 403, 'a wrong password confirms nothing');
    consoleErrors.length = 0; // the refused password logs its 403
    await page.fill('[data-screen=verify] input[name=password]', PASSWORD);
    await page.locator('[data-action=confirm-email]').click();
    await page.locator('[data-screen=verified]', { hasText: T.confirmed }).waitFor();
    assert((await zoe.ctx.request.get(BASE + '/api/v1/me')).status() === 401, 'the link signs nobody in');
    await page.locator('[data-screen=verified] a.btn').click();
    await page.waitForURL('**/login');
    await signIn(page, ZOE);
    await page.getByText(T.noBrain).waitFor();
    const me = await zoe.api.get('/me');
    assert(me.user.role === 'member' && me.can_create_brain, 'a member who may own brains');

    // Signing up again with the same address looks the same from outside.
    const again = await visitor('again');
    const seen = mails.length;
    await again.page.goto(BASE + '/signup');
    await signUpForm(again.page, 'Someone Else', ZOE);
    await again.page.locator('[data-screen=signup-sent]', { hasText: ZOE }).waitFor();
    const told = await mailFor(ZOE, seen);
    assert(!told.text.includes('/verify-email/') && told.text.includes('/login'), 'the address is told it already has an account');
    await again.ctx.close();
    pages.splice(pages.indexOf(again.page), 1);
  });

  await test('quotas: a second brain and a file past the limit are refused; the account page shows the usage', async () => {
    const page = zoe.page;
    await page.getByRole('button', { name: T.newBrain }).click();
    await page.fill('input[name=brain-name]', 'Clients');
    await page.click('.dialog button[type=submit]');
    await page.waitForURL('**/b/clients-*');
    slug = new URL(page.url()).pathname.split('/')[2];
    assert(/^clients-[0-9a-f]{6}$/.test(slug), 'the address of a member brain cannot be guessed: ' + slug);

    await page.locator('.brain-switch').click();
    await page.locator('.menu .menu-item', { hasText: T.newBrain }).click();
    await page.fill('input[name=brain-name]', 'Second');
    await page.click('.dialog button[type=submit]');
    await page.locator('.dialog .form-error', { hasText: T.quotaBrains }).waitFor();
    await page.keyboard.press('Escape');
    assert((await zoe.api.get('/brains')).brains.length === 1, 'no second brain');

    await zoe.api.write(slug, 'notes/big.md', 'x'.repeat(700 * 1024));
    const refused = await zoe.ctx.request.put(`${BASE}/api/v1/brains/${slug}/files/notes/more.md`, {
      data: 'x'.repeat(400 * 1024), headers: { origin: BASE, 'content-type': 'application/octet-stream' },
    });
    assert(refused.status() === 413 && (await refused.json()).error.code === 'error-quota-storage', 'storage quota: ' + refused.status());
    consoleErrors.length = 0; // the refusals log their status

    await page.goto(`${BASE}/settings/profile`);
    const usage = page.locator('[data-panel=usage]');
    await usage.locator('[data-field=brains]', { hasText: T.of }).waitFor();
    const storage = await usage.locator('[data-field=storage]').innerText();
    assert(/700\.0 KB/.test(storage) && /1\.0 MB/.test(storage), 'storage against its limit: ' + storage);
    // The archive of a brain the account owns.
    const href = await usage.locator(`[data-brain="${slug}"] [data-action=download]`).getAttribute('href');
    const archive = await zoe.ctx.request.get(BASE + href);
    const bytes = await archive.body();
    assert(archive.status() === 200 && bytes[0] === 0x1f && bytes[1] === 0x8b, 'a gzip archive is served');
    assert(/attachment; filename="clients-[0-9a-f]{6}\.tar\.gz"/.test(archive.headers()['content-disposition']), 'as a download');
    await shot(page, 'account-usage');
    // Room is made again for the rest of the suite.
    await zoe.api.write(slug, 'notes/big.md', 'small');
  });

  await test('sharing by e-mail: no directory; an account gets the folder, a stranger is invited and gets it after signing up', async () => {
    const page = zoe.page;
    const listed = (await zoe.api.get('/users'));
    assert(listed.directory === false && listed.users.length === 1 && listed.users[0].email === ZOE, 'a member sees no other account');

    // Yan already has a confirmed account.
    const yan = await visitor('yan');
    let seen = mails.length;
    await yan.page.goto(BASE + '/signup');
    await signUpForm(yan.page, 'Yan Hosted', YAN);
    await yan.page.locator('[data-screen=signup-sent]').waitFor();
    await yan.page.goto(BASE + linkIn(await mailFor(YAN, seen), 'verify-email'));
    await yan.page.fill('[data-screen=verify] input[name=password]', PASSWORD);
    await yan.page.locator('[data-action=confirm-email]').click();
    await yan.page.locator('[data-screen=verified]').waitFor();
    await signIn(yan.page, YAN);
    await yan.page.getByText(T.noBrain).waitFor();

    await page.goto(`${BASE}/b/${slug}`);
    await page.locator('[data-action=share-folder]').click();
    const dialog = page.locator('.dialog');
    const form = dialog.locator('[data-form=share-email]');
    await form.locator('input[name=share-email]').waitFor();
    assert((await dialog.locator('select.grow').count()) === 0, 'there is no list of people to pick from');

    seen = mails.length;
    await form.locator('input[name=share-email]').fill(YAN);
    await form.locator('select').selectOption('editor');
    await form.locator('button[type=submit]').click();
    await form.locator('[data-note=shared]', { hasText: T.toldByMail }).waitFor();
    await dialog.locator(`.grant-row[data-user="${YAN}"]`).waitFor();
    await mailFor(YAN, seen);
    // The brain appears for Yan without reloading, and he can write in it.
    await yan.page.locator('.brain-switch', { hasText: 'Clients' }).waitFor({ timeout: 10000 });
    await yan.api.write(slug, 'notes/from-yan.md', 'bonjour');
    assert((await yan.api.get('/me/usage')).usage.storage_bytes === 0, 'what a collaborator writes does not count for them');
    assert((await zoe.api.get('/me/usage')).usage.storage_bytes > 0, 'it counts for the owner');

    // Kim has no account: the same answer, and the share waits.
    seen = mails.length;
    await form.locator('input[name=share-email]').fill(KIM);
    await form.locator('select').selectOption('read');
    await form.locator('button[type=submit]').click();
    await form.locator('[data-note=shared]', { hasText: KIM }).waitFor();
    const waiting = dialog.locator('[data-list=pending-shares]');
    await waiting.locator(`[data-pending="${KIM}"]`).waitFor();
    await waiting.locator('h3', { hasText: T.waiting }).waitFor();
    await shot(page, 'share-by-email');
    const invitation = await mailFor(KIM, seen);
    const signup = linkIn(invitation, 'signup');
    assert(signup.includes(encodeURIComponent(KIM)) && invitation.text.includes('Clients'), 'the invitation names the brain and carries the address');

    // A waiting share can be cancelled.
    await form.locator('input[name=share-email]').fill('ghost.hosted@example.org');
    await form.locator('button[type=submit]').click();
    const ghost = waiting.locator('[data-pending="ghost.hosted@example.org"]');
    await ghost.waitFor();
    await ghost.locator('[data-action=cancel-share]').click();
    await ghost.waitFor({ state: 'detached' });
    await page.keyboard.press('Escape');

    // Kim follows the invitation: the address is filled in, and once it
    // is confirmed the brain is there.
    const kim = await visitor('kim');
    seen = mails.length;
    await kim.page.goto(BASE + signup);
    await kim.page.locator('[data-form=signup]').waitFor();
    assert((await kim.page.inputValue('input[name=email]')) === KIM, 'the address comes with the link');
    await signUpForm(kim.page, 'Kim Hosted', null);
    await kim.page.locator('[data-screen=signup-sent]').waitFor();
    assert((await zoe.api.get(`/brains/${slug}/shares`)).shares.length === 1, 'still waiting until the address is confirmed');
    await kim.page.goto(BASE + linkIn(await mailFor(KIM, seen), 'verify-email'));
    await kim.page.fill('[data-screen=verify] input[name=password]', PASSWORD);
    await kim.page.locator('[data-action=confirm-email]').click();
    await kim.page.locator('[data-screen=verified]').waitFor();
    await signIn(kim.page, KIM);
    await kim.page.locator('.brain-switch', { hasText: 'Clients' }).waitFor({ timeout: 10000 });
    assert((await kim.api.get('/brains')).brains[0].level === 'read', 'as a reader');
    assert((await zoe.api.get(`/brains/${slug}/shares`)).shares.length === 0, 'nothing waits any more');
    assert((await kim.api.get('/users')).users.length === 1, 'collaborators do not get a directory either');
    assert((await kim.api.get(`/brains/${slug}/grants`)).grants.length === 0, 'nor the list of who else is there');
    for (const v of [yan, kim]) { await v.ctx.close(); pages.splice(pages.indexOf(v.page), 1); }
  });

  await test('help & feedback: bug and idea forms open outside the app, with the version and the platform', async () => {
    const page = zoe.page;
    const version = (await zoe.api.get('/status')).version;
    // GitHub is not reached from the tests.
    await zoe.ctx.route('https://github.com/**', (route) => route.fulfill({ status: 200, contentType: 'text/html', body: '<title>issue form</title>' }));
    await page.goto(`${BASE}/b/${slug}`);
    const open = async (action) => {
      const link = page.locator(`.menu [data-action=${action}]`);
      if (!(await link.isVisible())) await page.click('.avatar-btn');
      await link.waitFor();
      const [tab] = await Promise.all([zoe.ctx.waitForEvent('page'), link.click()]);
      const url = new URL(tab.url());
      await tab.close();
      return url;
    };
    await page.click('.avatar-btn');
    await page.locator('.menu [data-menu=help]', { hasText: T.help }).waitFor();
    const bug = await open('report-bug');
    assert(bug.origin + bug.pathname === `${REPOSITORY}/issues/new`, 'the bug form of the repository: ' + bug);
    assert(bug.searchParams.get('template') === 'bug.yml', 'bug template');
    assert(bug.searchParams.get('version') === version, 'version prefilled: ' + bug.searchParams.get('version'));
    assert(/^web · Mozilla\//.test(bug.searchParams.get('platform')), 'platform prefilled: ' + bug.searchParams.get('platform'));
    const idea = await open('suggest-idea');
    assert(idea.href === `${REPOSITORY}/issues/new?template=idea.yml`, 'the idea form: ' + idea);
    assert(new URL(page.url()).pathname === `/b/${slug}`, 'the app stayed where it was');

    // Phones find the same entries under "More".
    const phone = await newContext(browser, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
    await phone.addCookies(await zoe.ctx.cookies());
    const small = await phone.newPage();
    watch(small, 'phone');
    await small.goto(`${BASE}/settings/more`);
    const href = await small.locator('[data-list=help] [data-action=report-bug]').getAttribute('href');
    assert(href.startsWith(`${REPOSITORY}/issues/new?template=bug.yml&version=`), 'the same link on a phone: ' + href);
    assert((await small.locator('[data-list=help] [data-action=suggest-idea]').getAttribute('target')) === '_blank', 'opens outside the app');
    await phone.close();
    pages.splice(pages.indexOf(small), 1);
  });

  await test('administrators: other people\'s brains are neither listed nor opened; one is removed by its address', async () => {
    // Zoé gets room for a second brain, the one to remove.
    await A.patch('/admin/settings', { max_brains_per_member: 2 });
    const spam = (await zoe.api.post('/brains', { name: 'Spam' })).brain.slug;
    await zoe.api.write(spam, 'ad.md', 'buy now');
    await A.post('/brains', { name: 'Operations' });

    assert((await A.get('/me')).brains_private === true, 'the app is told the role opens no brain');
    const listed = (await A.get('/brains')).brains.map((b) => b.slug);
    assert(listed.length === 1 && listed[0] === 'operations', 'only their own brain: ' + listed);
    for (const path of ['', '/tree', '/files/notes/big.md', '/search?q=small', '/graph', '/export']) {
      assert((await A.raw(`/brains/${slug}${path}`)).status() === 404, `not found for the administrator: ${path}`);
      assert((await zoe.api.raw(`/brains/${slug}${path}`)).status() === 200, `found for its owner: ${path}`);
    }
    assert((await A.raw(`/sync/${slug}/snapshot`)).status() === 404, 'nor through sync');

    await admin.goto(`${BASE}/admin/brains`);
    await admin.locator('[data-table=brains] tr[data-brain=operations]').waitFor();
    assert((await admin.locator('[data-table=brains] tbody tr').count()) === 1, 'the list holds their own brain');
    assert(!(await admin.content()).includes(slug), 'the page does not name the other brains');
    await shot(admin, 'admin-brains-open-instance');

    // Accounts with their usage in numbers; no reset link into them.
    await admin.goto(`${BASE}/admin/members`);
    const row = admin.locator(`[data-table=members] tr[data-email="${ZOE}"]`);
    await row.locator('[data-cell=usage]', { hasText: '2 brains' }).waitFor();
    assert((await row.locator('[data-action=reset-link]').count()) === 0, 'no reset link for someone else');
    assert((await admin.locator(`tr[data-email="${EMAIL}"] [data-action=reset-link]`).count()) === 1, 'one for themself');

    // The audit log tells that brains were made and shared, not which.
    await admin.goto(`${BASE}/admin/audit`);
    await admin.locator('[data-table=audit] tbody tr').first().waitFor();
    const log = await admin.locator('[data-table=audit]').innerText();
    assert(log.includes('brain.created') && log.includes('operations'), 'their own entries are whole');
    assert(!log.includes(slug) && !log.includes(spam) && !log.includes('→'), 'the others say neither where nor to whom');

    // Removing what must not be hosted, from a link someone reported.
    await admin.goto(`${BASE}/admin/brains`);
    const form = admin.locator('[data-form=remove-brain]');
    await form.locator('input[name=brain-address]').fill(`${BASE}/b/${spam}/ad.md`);
    await form.locator('button[type=submit]').click();
    await admin.locator('.dialog .notice', { hasText: spam }).waitFor();
    await admin.locator('[data-action=confirm-remove]').click();
    await admin.locator('.dialog').waitFor({ state: 'detached' });
    await eventually(async () => !(await zoe.api.get('/brains')).brains.some((b) => b.slug === spam), 'the brain is gone for its owner');
    assert((await zoe.api.get('/brains')).brains.some((b) => b.slug === slug), 'the other one is untouched');
    assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
  });

  await test('administrators: every brain of the instance is listed with its owners; a private one is marked and cannot be opened', async () => {
    // A brain made by an account from before sign-ups, once they are
    // closed again, is one the role opens.
    await A.patch('/admin/settings', { registration: 'closed' });
    await A.post('/brains', { name: 'Handbook' });
    await admin.goto(`${BASE}/admin/brains`);
    await admin.locator('nav.subnav a[href="/admin/brains"][aria-current=page]').waitFor();
    const table = admin.locator('[data-table=instance-brains]');
    const normal = table.locator('tbody tr', { hasText: 'Handbook' });
    await normal.locator('a[href="/b/handbook"]', { hasText: 'Handbook' }).waitFor();
    assert((await normal.locator('[data-badge=private]').count()) === 0, 'a brain the role opens is not marked');
    assert((await normal.locator('[data-cell=owners]').innerText()).includes(EMAIL), 'its owner: ' + await normal.innerText());
    // Zoé's brain dates from open sign-ups: its name and its owner, no link.
    const priv = table.locator('tbody tr', { hasText: 'Clients' });
    await priv.locator('[data-badge=private]', { hasText: T.private }).waitFor();
    const text = await priv.innerText();
    assert(text.includes('Clients') && text.includes('Zoé Hosted') && text.includes(ZOE), 'name and owner: ' + text);
    assert((await priv.locator('a').count()) === 0, 'no link to a brain that would not open');
    assert((await A.raw(`/brains/${slug}/tree`)).status() === 404, 'and it does not open');
    assert((await table.locator('tbody tr').count()) === 3, 'every brain of the instance is there');
    assert(!(await admin.locator('[data-panel=instance-brains]').innerHTML()).includes(slug), 'neither its address nor anything it holds');
    await shot(admin, 'admin-instance-brains');

    // A member has neither the entry nor the list.
    await zoe.page.goto(`${BASE}/admin/brains`);
    await zoe.page.locator('nav.subnav a[href="/admin/members"]').waitFor();
    assert((await zoe.page.locator('nav.subnav a[href="/admin/brains"]').count()) === 0, 'no Brains entry for a member');
    assert((await zoe.page.locator('[data-panel=instance-brains]').count()) === 0, 'nor the list');
    assert((await zoe.api.raw('/admin/brains')).status() === 403, 'the server refuses it too');
    await A.patch('/admin/settings', { registration: 'open' });
    assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
  });

  await test('leaving: the dialog names the brains that go, and the account is deleted with them', async () => {
    const page = zoe.page;
    await page.goto(`${BASE}/settings/profile`);
    await page.locator('[data-panel=delete-account] [data-action=delete-account]').click();
    const form = page.locator('[data-form=delete-account]');
    await form.locator('[data-note=owned-brains]', { hasText: 'Clients' }).waitFor();
    await page.fill('input[name=confirm-email]', ZOE);
    await page.fill('input[name=delete-password]', PASSWORD);
    await form.locator('[data-action=delete-account-confirm]').click();
    await page.waitForURL('**/login');
    const brains = (await A.get('/brains')).brains.map((b) => b.slug);
    assert(!brains.includes(slug), 'the brain went to the trash with the account');
    assert(!JSON.stringify(await A.get('/users')).includes(ZOE), 'the account is gone');
    assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
  });

  provider.server.close();
  await browser.close();
  process.exit(finish());
})().catch((e) => { console.error(e); process.exit(1); });
