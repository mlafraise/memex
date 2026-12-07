// End-to-end suite of soft forgetting: archiving a note, "replaced by",
// archiving a passage of a note, and the notes to sort.
//
// Started by run.sh against a server of its own (BASE, SETUP_KEY, WORK).
'use strict';
const { chromium } = require('playwright');
const { suite, assert, eventually, enc, LANG, PASSWORD } = require('./lib');

const BASE = process.env.BASE;
const KEY = process.env.SETUP_KEY;
const T = {
  en: { archive: 'Archive', restoreNote: 'Restore from the archive', supersede: 'Replaced by…', archivedNote: 'This note is archived', replaced: 'replaced by' },
  fr: { archive: 'Archiver', restoreNote: 'Sortir des archives', supersede: 'Remplacée par…', archivedNote: 'Cette note est archivée', replaced: 'remplacée par' },
}[LANG];

const SLUG = 'memoire';
const OLD = 'Projects/Old plan.md';
const NEW = 'Projects/New plan.md';
const OLD_TEXT = '# Old plan\n\nThe quagga roadmap.\n';
const NEW_TEXT = '# New plan\n\nThe quagga roadmap, revised.\n\n## Before\n\nThe dodo idea was dropped.\n\n### Why\n\nToo slow.\n\n## Next\n\nShip.\n';
const STALE = ['Notes/Stale one.md', 'Notes/Stale two.md', 'Notes/Stale three.md'];

(async () => {
  const browser = await chromium.launch();
  const { test, watch, newContext, api, row, contextMenu, saved, mode, shot, finish, consoleErrors } = suite('forgetting', BASE);
  console.log(`== soft forgetting suite on ${BASE} ==`);
  const ctx = await newContext(browser);
  const A = api(ctx);
  await A.post('/auth/bootstrap', { key: KEY, email: 'admin.forgetting@example.org', name: 'Admin', password: PASSWORD });
  await A.post('/brains', { name: 'Mémoire' });
  await A.write(SLUG, OLD, OLD_TEXT);
  await A.write(SLUG, NEW, NEW_TEXT);
  for (const p of STALE) await A.write(SLUG, p, `# ${p}\n\nquagga leftovers\n`);
  const page = await ctx.newPage();
  watch(page, 'admin');
  await page.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);
  const hits = async (q, extra = '') => (await A.get(`/brains/${SLUG}/search?q=${q}${extra}`)).hits.map((h) => h.path).sort();
  const changes = async (p) => (await A.get(`/brains/${SLUG}/history/${enc(p)}`)).changes.length;
  const archivedRow = (p) => page.locator(`.tree [data-path="${p}"][data-archived]`);

  await test('a note is archived from its menu: muted in the explorer, a banner, nothing deleted', async () => {
    await page.goto(`${BASE}/b/${SLUG}/${enc(OLD)}`);
    await row(page, OLD).waitFor();
    assert((await page.locator('[data-action=toggle-archived]').count()) === 0, 'no toggle while nothing is archived');
    await contextMenu(page, OLD, T.archive);
    await archivedRow(OLD).waitFor();
    await page.locator('[data-banner=shelved]', { hasText: T.archivedNote }).waitFor();
    assert((await A.read(SLUG, OLD)) === '---\narchived: true\n---\n' + OLD_TEXT, 'the state is in the note, its text untouched');
    assert((await changes(OLD)) === 2, 'one entry of the history for the action');
    const color = (p) => row(page, p).locator('.name').evaluate((el) => getComputedStyle(el).color);
    assert((await color(OLD)) !== (await color(NEW)), 'the archived note is shown muted');
    await shot(page, 'forgetting-archived-note');
  });

  await test('the explorer hides archived notes on request, and shows them again', async () => {
    const toggle = page.locator('[data-action=toggle-archived]');
    await toggle.click();
    await eventually(async () => (await row(page, OLD).count()) === 0, 'the archived note is hidden');
    assert((await row(page, NEW).count()) === 1, 'the others stay');
    await page.reload();
    await row(page, NEW).waitFor();
    assert((await row(page, OLD).count()) === 0, 'the choice is remembered');
    // Hidden from the list only: the note is still there.
    await page.locator('[data-banner=shelved]').waitFor();
    await page.locator('[data-action=toggle-archived]').click();
    await archivedRow(OLD).waitFor();
  });

  await test('search leaves archived notes out unless asked', async () => {
    assert(JSON.stringify(await hits('roadmap')) === JSON.stringify([NEW]), 'the API leaves it out by default');
    await page.goto(`${BASE}/search?q=roadmap`);
    await page.locator('[data-list=hits] .hit').first().waitFor();
    assert((await page.locator('[data-list=hits] .hit').count()) === 1, 'one hit by default');
    await page.click('.search-page [data-action=include-archived]');
    await eventually(async () => (await page.locator('[data-list=hits] .hit').count()) === 2, 'two hits when archived notes are included');
    await page.locator('[data-list=hits] .hit.archived [data-badge=archived]').waitFor();
    await shot(page, 'forgetting-search');
  });

  await test('the graph leaves archived notes out unless asked', async () => {
    const nodes = async (extra = '') => (await A.get(`/brains/${SLUG}/graph${extra}`)).nodes.map((n) => n.path);
    assert(!(await nodes()).includes(OLD), 'out of the default view');
    assert((await nodes('?include_archived=true')).includes(OLD), 'in when asked for');
    await page.goto(`${BASE}/b/${SLUG}/graph`);
    const toggle = page.locator('.graph-tools [data-action=include-archived]');
    await toggle.waitFor();
    const asked = page.waitForRequest((r) => r.url().includes('/graph?include_archived=true'));
    await toggle.click();
    await asked;
    assert((await toggle.getAttribute('aria-pressed')) === 'true', 'the toggle says it is on');
  });

  await test('one click restores the note, byte for byte', async () => {
    await page.goto(`${BASE}/b/${SLUG}/${enc(OLD)}`);
    await page.locator('[data-action=restore-note]').click();
    await eventually(async () => (await A.read(SLUG, OLD)) === OLD_TEXT, 'the note is as it was');
    await eventually(async () => (await page.locator('[data-banner=shelved]').count()) === 0, 'the banner is gone');
    await eventually(async () => (await archivedRow(OLD).count()) === 0, 'no longer muted');
    assert((await changes(OLD)) === 3, 'one more entry of the history');
    assert((await hits('roadmap')).length === 2, 'back in search');
  });

  await test('a note is marked as replaced by another: the reader is sent to the new one', async () => {
    await contextMenu(page, OLD, T.supersede);
    const dialog = page.locator('[data-dialog=supersede]');
    await dialog.waitFor();
    assert((await dialog.locator(`[data-path="${OLD}"]`).count()) === 0, 'a note does not replace itself');
    await dialog.locator(`[data-path="${NEW}"]`).click();
    await dialog.locator('button[type=submit]').click();
    const link = page.locator('[data-banner=shelved] [data-superseded-by]');
    await link.waitFor();
    assert((await page.locator('[data-banner=shelved]').innerText()).includes(T.replaced), 'the banner says it was replaced');
    assert((await A.read(SLUG, OLD)) === '---\nsuperseded_by: "[[Projects/New plan]]"\n---\n' + OLD_TEXT, 'written as a wiki link in the note');
    assert(JSON.stringify(await hits('roadmap')) === JSON.stringify([NEW]), 'treated as archived by search');
    await archivedRow(OLD).waitFor();
    await shot(page, 'forgetting-superseded');
    await link.click();
    await page.waitForURL(`**/b/${SLUG}/${enc(NEW)}`);
    // Restoring removes the mark too.
    await page.goto(`${BASE}/b/${SLUG}/${enc(OLD)}`);
    await page.locator('[data-action=restore-note]').click();
    await eventually(async () => (await A.read(SLUG, OLD)) === OLD_TEXT, 'restored');
  });

  await test('a section is archived from the editor: muted, kept in the file, out of search', async () => {
    await page.goto(`${BASE}/b/${SLUG}/${enc(NEW)}`);
    await mode(page, 'edit');
    await page.locator('.cm-line', { hasText: '## Before' }).click();
    await page.locator('[data-action=archive-selection]').click();
    await eventually(async () => (await page.locator('.cm-line.cm-archived').count()) >= 6, 'the passage is muted in the editor');
    await saved(page);
    const stored = await A.read(SLUG, NEW);
    const expected = NEW_TEXT.replace('## Before', '<!-- memex:archived -->\n## Before').replace('Too slow.\n', 'Too slow.\n<!-- /memex:archived -->\n');
    assert(stored === expected, 'two marker lines around the section, every line kept: ' + JSON.stringify(stored));
    assert((await hits('dodo')).length === 0, 'the passage is out of search');
    assert(JSON.stringify(await hits('revised')) === JSON.stringify([NEW]), 'the rest of the note is found');
    assert(JSON.stringify(await hits('dodo', '&include_archived=true')) === JSON.stringify([NEW]), 'the passage is found when asked for');
    await shot(page, 'forgetting-passage-editor');
  });

  await test('the reading view shows the passage muted and restores it in one click', async () => {
    await mode(page, 'read');
    const passage = page.locator('.md .archived-passage');
    await passage.waitFor();
    assert((await passage.innerText()).includes('The dodo idea was dropped.'), 'the passage is still readable');
    assert(!(await page.locator('.md').innerText()).includes('memex:archived'), 'the markers are not shown');
    await shot(page, 'forgetting-passage-read');
    await passage.locator('[data-restore]').click();
    await eventually(async () => (await A.read(SLUG, NEW)) === NEW_TEXT, 'the note is as it was');
    await eventually(async () => (await page.locator('.md .archived-passage').count()) === 0, 'shown as plain text again');
    assert((await hits('dodo')).length === 1, 'back in search');
  });

  await test('selected lines are archived, and restored from the editor with the same button', async () => {
    await mode(page, 'edit');
    await page.locator('.cm-line', { hasText: 'Ship.' }).click();
    await page.locator('[data-action=archive-selection]').click();
    await saved(page);
    assert((await A.read(SLUG, NEW)).endsWith('<!-- memex:archived -->\nShip.\n<!-- /memex:archived -->\n'), 'the line is archived');
    await page.locator('.cm-line', { hasText: 'Ship.' }).click();
    await page.locator('[data-action=archive-selection]').click();
    await saved(page);
    assert((await A.read(SLUG, NEW)) === NEW_TEXT, 'restored to the same text');
    await mode(page, 'read');
  });

  await test('to sort: old notes are listed, several are archived in one action, none on its own', async () => {
    assert((await A.get(`/brains/${SLUG}/to-sort`)).notes.length === 0, 'nothing is old on a fresh server');
    // Notes cannot be aged through the API. The list below is made of real
    // notes, as the server would answer it months later; archiving them
    // goes through the server for real.
    await page.route('**/api/v1/brains/*/to-sort*', async (route) => {
      const tree = await A.get(`/brains/${SLUG}/tree`);
      const old = Math.floor(Date.now() / 1000) - 400 * 86400;
      const notes = tree.entries
        .filter((e) => STALE.includes(e.path) && !e.archived)
        .map((e) => ({ path: e.path, size: e.size, updated_at: old, read_at: null, reads: 0, level: 'owner' }));
      await route.fulfill({ json: { notes, total: notes.length, older_than_days: 180, reads_recorded: true, now: old + 400 * 86400 } });
    });
    await page.goto(`${BASE}/b/${SLUG}`);
    await page.locator('[data-nav=to-sort]').click();
    await page.waitForURL('**view=to-sort');
    const rows = page.locator('[data-list=to-sort] .sort-row');
    await eventually(async () => (await rows.count()) === 3, 'three notes to sort');
    const go = page.locator('[data-action=archive-picked]');
    assert(await go.isDisabled(), 'nothing is picked at first');
    await page.locator(`.sort-row[data-path="${STALE[0]}"] input[name=pick]`).check();
    await page.locator(`.sort-row[data-path="${STALE[1]}"] input[name=pick]`).check();
    await shot(page, 'forgetting-to-sort');
    const before = (await A.get(`/brains/${SLUG}/changes?limit=200`)).changes.length;
    await go.click();
    await eventually(async () => (await rows.count()) === 1, 'the two notes left the list');
    for (const p of STALE.slice(0, 2)) assert((await A.read(SLUG, p)).startsWith('---\narchived: true\n---\n# '), `${p} is archived, not deleted`);
    assert(!(await A.read(SLUG, STALE[2])).includes('archived'), 'the note that was not picked is untouched');
    const after = (await A.get(`/brains/${SLUG}/changes?limit=200`)).changes;
    assert(after.length === before + 2 && after[0].commit_oid === after[1].commit_oid, 'the two notes were archived as one action: ' + JSON.stringify(after.slice(0, 2)));
    // One click archives one note.
    await page.locator(`.sort-row[data-path="${STALE[2]}"] [data-action=archive-one]`).click();
    await eventually(async () => (await A.read(SLUG, STALE[2])).startsWith('---\narchived: true'), 'archived in one click');
    await page.unroute('**/api/v1/brains/*/to-sort*');
  });

  await test('nothing was logged as an error by the pages', async () => {
    assert(consoleErrors.length === 0, 'console errors: ' + consoleErrors.join(' | '));
  });

  await browser.close();
  process.exit(finish());
})();
