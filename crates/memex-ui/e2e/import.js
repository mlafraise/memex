// End-to-end suite of the import of existing notes: a folder chosen in the
// browser (an Obsidian vault), a .zip file (a Notion export), "Import here"
// on a folder, and what the report says.
//
// Started by run.sh against a server of its own (BASE, SETUP_KEY, WORK).
'use strict';
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const zlib = require('zlib');
const { suite, assert, eventually, enc, LANG, WORK, PASSWORD } = require('./lib');

const BASE = process.env.BASE;
const KEY = process.env.SETUP_KEY;
const T = {
  en: { here: 'Import here…', hidden: 'hidden files and folders', identical: 'already in the brain, identical', notZip: 'not a .zip archive' },
  fr: { here: 'Importer ici…', hidden: 'fichiers et dossiers cachés', identical: 'déjà dans le brain, à l’identique', notZip: 'archive .zip' },
}[LANG];

// A one-pixel PNG, as an attachment of the vault.
const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==', 'base64');

// What an Obsidian vault looks like on disk.
const VAULT = {
  'Welcome.md': '# Welcome\n\nSee [[Ideas/What next?]] and [[Daily/2024-05-01]].\n\n![[Files/pixel.png]]\n',
  'Ideas/What next?.md': '# What next?\n\nThe okapi plan. Back to [[Welcome]].\n',
  'Daily/2024-05-01.md': '# 1 May\n\nNothing about the okapi here.\n',
  'Files/pixel.png': PNG,
  '.obsidian/app.json': '{}',
  '.obsidian/workspace.json': '{}',
  '.trash/Gone.md': '# Gone\n',
  'Thumbs.db': 'x',
};
// The files of the vault that are notes or attachments.
const KEPT = 4;

// A Notion export: an identifier at the end of every name, links encoded
// like addresses.
const N1 = '0123456789abcdef0123456789abcdef';
const N2 = 'fedcba9876543210fedcba9876543210';
const N3 = '00112233445566778899aabbccddeeff';
const NOTION = {
  [`Export/Road map ${N1}.md`]: `# Road map\n\n[Launch](Road%20map%20${N1}/Launch%20${N2}.md) and [Team](Road%20map%20${N1}/Team%20${N3}.md)\n`,
  [`Export/Road map ${N1}/Launch ${N2}.md`]: `# Launch\n\nThe axolotl date. [Up](../Road%20map%20${N1}.md)\n`,
  [`Export/Road map ${N1}/Team ${N3}.md`]: '# Team\n\nWho does what.\n',
};

function writeTree(root, files) {
  for (const [name, body] of Object.entries(files)) {
    const file = path.join(root, name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, body);
  }
}

const CRC = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n += 1) {
    let c = n;
    for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return (buf) => {
    let c = 0xffffffff;
    for (const b of buf) c = table[(c ^ b) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  };
})();

// A .zip archive of the given files (deflate, names in UTF-8).
function zipOf(files) {
  const parts = [];
  const central = [];
  let offset = 0;
  for (const [name, body] of Object.entries(files)) {
    const raw = Buffer.from(body);
    const packed = zlib.deflateRawSync(raw);
    const file = Buffer.from(name, 'utf8');
    const head = Buffer.alloc(30);
    head.writeUInt32LE(0x04034b50, 0);
    head.writeUInt16LE(20, 4);
    head.writeUInt16LE(0x0800, 6);
    head.writeUInt16LE(8, 8);
    head.writeUInt32LE(CRC(raw), 14);
    head.writeUInt32LE(packed.length, 18);
    head.writeUInt32LE(raw.length, 22);
    head.writeUInt16LE(file.length, 26);
    const entry = Buffer.alloc(46);
    entry.writeUInt32LE(0x02014b50, 0);
    entry.writeUInt16LE(20, 4);
    entry.writeUInt16LE(20, 6);
    head.copy(entry, 8, 6, 30);
    entry.writeUInt32LE(offset, 42);
    parts.push(head, file, packed);
    central.push(entry, file);
    offset += head.length + file.length + packed.length;
  }
  const directory = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(central.length / 2, 8);
  end.writeUInt16LE(central.length / 2, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, directory, end]);
}

(async () => {
  const browser = await chromium.launch();
  const { test, watch, newContext, api, row, contextMenu, shot, finish, consoleErrors } = suite('import', BASE);
  console.log(`== import suite on ${BASE} ==`);
  const source = path.join(WORK, 'import-source');
  const vault = path.join(source, 'My vault');
  writeTree(vault, VAULT);
  const notionZip = path.join(source, 'Notion export.zip');
  fs.writeFileSync(notionZip, zipOf(NOTION));
  const notZip = path.join(source, 'Not an archive.zip');
  fs.writeFileSync(notZip, 'this is no archive');

  const ctx = await newContext(browser);
  const A = api(ctx);
  await A.post('/auth/bootstrap', { key: KEY, email: 'admin.import@example.org', name: 'Ada Import', password: PASSWORD });
  const page = await ctx.newPage();
  watch(page, 'admin');
  await page.addInitScript((l) => localStorage.setItem('memex.lang', l), LANG);

  const form = page.locator('[data-form=import]');
  const report = page.locator('[data-import=report]');
  const count = async (what) => Number(await report.locator(`[data-import=${what}]`).getAttribute('data-count'));
  const reason = async (code) => {
    const item = report.locator(`[data-import=reasons] [data-reason=${code}]`);
    return (await item.count()) ? item.first().textContent() : '';
  };
  const slugOf = async (name) => (await A.get('/brains')).brains.find((b) => b.name === name).slug;
  const hits = async (slug, q) => (await A.get(`/brains/${slug}/search?q=${q}`)).hits.map((h) => h.path).sort();
  let vaultSlug;

  await test('with no brain yet, a folder becomes a brain: report, renamed names, links, history', async () => {
    await page.goto(BASE + '/');
    await page.locator('[data-action=import]').click();
    await form.waitFor();
    assert((await form.getAttribute('data-phase')) === 'choose', 'the dialog starts with the choice');
    assert(await page.locator('[data-action=import-start]').isDisabled(), 'nothing to import yet');
    await page.locator('input[data-import=folder]').setInputFiles(vault);
    await page.locator('[data-import=selected]', { hasText: 'My vault' }).waitFor();
    await shot(page, 'import-1-chosen');
    await page.locator('[data-action=import-start]').click();
    await report.waitFor();
    assert((await report.getAttribute('data-state')) === 'done', 'the import went to its end');
    assert((await count('imported')) === KEPT, 'every note and attachment came in');
    assert((await count('renamed')) === 1, 'one name had to change');
    await report.locator('[data-import=renamed]', { hasText: 'Ideas/What next-.md' }).waitFor();
    assert((await count('links-rewritten')) === 1, 'the link to the renamed note follows it');
    // What was left out is counted by reason (the list may be folded).
    assert((await reason('hidden')).includes(T.hidden), 'hidden files are counted, in words');
    assert((await reason('system')) !== '', 'so are the files of the system');
    await shot(page, 'import-2-report');

    await page.locator('[data-action=import-open]').click();
    vaultSlug = await slugOf('My vault');
    await page.waitForURL(`**/b/${vaultSlug}`);
    await row(page, 'Welcome.md').waitFor();
    await row(page, 'Ideas').waitFor();
    assert((await row(page, '.obsidian').count()) === 0, 'the settings of the other app stay out');

    assert((await A.read(vaultSlug, 'Welcome.md')) === VAULT['Welcome.md'].replace('What next?', 'What next-'), 'only the link to the renamed note changed');
    assert((await A.read(vaultSlug, 'Ideas/What next-.md')) === VAULT['Ideas/What next?.md'], 'the note itself is unchanged');
    assert((await A.raw(`/brains/${vaultSlug}/files/.obsidian/app.json`)).status() === 404, 'nothing hidden was imported');
    const picture = await (await A.raw(`/brains/${vaultSlug}/files/Files/pixel.png`)).body();
    assert(picture.equals(PNG), 'the attachment is the same bytes');
    assert(fs.readFileSync(path.join(vault, 'Ideas/What next?.md'), 'utf8') === VAULT['Ideas/What next?.md'], 'the original is untouched');
    // One entry of the history, under the name of who imported.
    const changes = (await A.get(`/brains/${vaultSlug}/history/Welcome.md`)).changes;
    assert(changes.length === 1 && JSON.stringify(changes[0]).includes('Ada Import'), 'attributed to the importer: ' + JSON.stringify(changes));
    await eventually(async () => (await hits(vaultSlug, 'okapi')).join() === 'Daily/2024-05-01.md,Ideas/What next-.md', 'the imported notes are searchable');
    // The rewritten link leads to the note.
    await row(page, 'Welcome.md').click();
    await page.locator('.md a', { hasText: 'What next' }).first().click();
    await page.waitForURL(`**/b/${vaultSlug}/${enc('Ideas/What next-.md')}`);
  });

  await test('a .zip of a Notion export: identifiers removed, links follow; a file that is no archive is refused', async () => {
    await page.locator('.brain-switch').click();
    await page.locator('.menu [data-action=import]').click();
    await form.waitFor();
    await page.locator('input[name=import-to][value=new]').check();
    await page.locator('input[data-import=zip]').setInputFiles(notZip);
    await page.locator('[data-action=import-start]').click();
    await form.locator('.form-error', { hasText: T.notZip }).waitFor();
    assert((await form.getAttribute('data-phase')) === 'choose', 'back to the choice after a refusal');
    assert(!(await A.get('/brains')).brains.some((b) => b.name === 'Not an archive'), 'no brain is left behind by a refused import');

    await page.locator('input[data-import=zip]').setInputFiles(notionZip);
    await page.locator('[data-import=selected]', { hasText: 'Notion export.zip' }).waitFor();
    await page.locator('[data-action=import-start]').click();
    await report.waitFor();
    assert((await report.getAttribute('data-state')) === 'done', 'the import went to its end');
    assert((await count('imported')) === 3, 'three pages');
    await report.locator('[data-import=notion]').waitFor();
    assert((await report.locator('[data-import=renamed]').count()) === 0, 'removing identifiers is not reported as renaming');
    await shot(page, 'import-3-notion');
    await page.locator('[data-action=import-close]').click();
    const slug = await slugOf('Notion export');
    assert((await A.read(slug, 'Road map.md')) === '# Road map\n\n[Launch](Road%20map/Launch.md) and [Team](Road%20map/Team.md)\n', 'links of the first page: ' + (await A.read(slug, 'Road map.md')));
    assert((await A.read(slug, 'Road map/Launch.md')) === '# Launch\n\nThe axolotl date. [Up](../Road%20map.md)\n', 'link back: ' + (await A.read(slug, 'Road map/Launch.md')));
    await eventually(async () => (await hits(slug, 'axolotl')).join() === 'Road map/Launch.md', 'the pages are searchable');
  });

  await test('"Import here" on a folder: in a folder named after the source, and nothing is ever replaced', async () => {
    await page.goto(`${BASE}/b/${vaultSlug}`);
    await row(page, 'Ideas').waitFor();
    const before = await A.read(vaultSlug, 'Ideas/What next-.md');
    const again = async () => {
      await contextMenu(page, 'Ideas', T.here);
      await form.waitFor();
      assert(await page.locator('input[name=import-to][value=here]').isChecked(), 'the folder is the destination offered first');
      await page.locator('input[data-import=folder]').setInputFiles(vault);
      await page.locator('[data-action=import-start]').click();
      await report.waitFor();
    };
    await again();
    assert((await count('imported')) === KEPT, 'the folder came in once more, under the folder');
    await page.locator('[data-action=import-open]').click();
    await row(page, 'Ideas/My vault/Welcome.md').waitFor();
    assert((await A.read(vaultSlug, 'Ideas/My vault/Ideas/What next-.md')) === VAULT['Ideas/What next?.md'], 'nested under the name of the source');
    assert((await A.read(vaultSlug, 'Ideas/What next-.md')) === before, 'what was there is untouched');

    // The same folder again: every file is already there.
    await again();
    assert((await report.locator('[data-import=imported]').count()) === 0 || (await count('imported')) === 0, 'nothing imported twice');
    assert((await count('skipped')) >= KEPT, 'the files already there are left out');
    assert((await reason('identical')).includes(T.identical), 'and the report says why');
    await shot(page, 'import-4-nothing-replaced');
    await page.locator('[data-action=import-close]').click();
    assert((await A.get(`/brains/${vaultSlug}/history/${enc('Ideas/My vault/Welcome.md')}`)).changes.length === 1, 'no second version of a file');
  });

  await test('no console errors', async () => {
    assert(consoleErrors.length === 0, 'console errors:\n' + consoleErrors.join('\n'));
  });

  await browser.close();
  process.exit(finish());
})().catch((e) => { console.error(e); process.exit(1); });
