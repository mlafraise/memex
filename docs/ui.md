# Web UI

The web UI is a single-page app written in Rust ([Leptos](https://leptos.dev) 0.8, client-side
rendering) and compiled to WebAssembly. The server embeds the build output
(`crates/memex-ui/dist/`) and serves it; there is no Node server and no CDN: everything is
self-hosted and works under the strict Content-Security-Policy set by the server.

![A note in the web UI](screenshots/note.png)

## Building

Requirements: the Rust toolchain of `rust-toolchain.toml` (with the `wasm32-unknown-unknown`
target) and the `wasm-bindgen` CLI in the **same version** as the `wasm-bindgen` crate pinned
in `crates/memex-ui/Cargo.toml`:

```sh
cargo install wasm-bindgen-cli --version 0.2.130 --locked
```

Then, from the repository root:

```sh
cargo xtask ui --release   # builds crates/memex-ui/dist/ (omit --release while developing)
cargo build -p memex-cli   # the server embeds dist/ (release builds embed it at compile time)
cargo xtask dev            # debug UI build, then `memex serve`
cargo xtask i18n-check     # every language defines the same translation keys
```

`cargo xtask ui` does what a bundler would do, without one:

1. builds `crates/memex-ui` for `wasm32-unknown-unknown` (the crate is *not* a member of the
   root workspace: it has its own `Cargo.lock` and `target/`);
2. runs `wasm-bindgen --target web --no-typescript` into `dist/`;
3. copies `crates/memex-ui/static/**` (HTML, CSS, icons, the editor bundle);
4. appends a content hash (`?v=…`) to the JS, WASM and CSS references, for cache busting.

In debug builds the server reads `dist/` from disk at each request: after `cargo xtask ui`, a
browser refresh is enough. `dist/` is build output and is not committed.

## Layout of the crate

```
crates/memex-ui/
  src/logic/      pure logic, unit-tested natively: Markdown rendering and sanitization,
                  wiki-link resolution, front matter, tree, fuzzy matching, relative times,
                  path encoding, graph layout, text diff, search modes, desktop sync state,
                  API types
  src/api.rs      REST client (docs/api.md)        src/state.rs     global signals
  src/realtime.rs WebSocket + polling fallback     src/i18n.rs      reactive translations
  src/app.rs      routing, session gate            src/components/  explorer, editor, palette,
                                                                    diff view, sync panel…
  src/pages/      shell, note, history, folder, graph, search, settings, admin, semantic,
                  auth, consent, connect (desktop onboarding)
  static/         index.html, app.css (design tokens as CSS variables), icons, editor.js
  editor/         the CodeMirror 6 bundle (JavaScript sources)
  e2e/            Playwright end-to-end tests
```

Only `logic` compiles on the host; everything else is gated on `target_arch = "wasm32"`.

## The editor bundle (CodeMirror 6)

The note editor is CodeMirror 6, wrapped by a small module (`editor/src/editor.js`) with a tiny
API (`create`, `getDoc`, `setDoc`, `setTheme`, `setNotes`, `setReadOnly`, `focus`, `destroy`,
wiki-link completion, Ctrl/Cmd+click on a wiki link). It is bundled into one self-contained ES
module, **`static/editor.js`, which is committed**: building Memex does not need Node.

Rebuild it only after changing `editor/`:

```sh
cd crates/memex-ui/editor
npm install
npm run build        # writes ../static/editor.js (esbuild, minified)
```

The app loads the bundle on demand, the first time a note is edited. If it cannot be loaded,
the editor falls back to a plain `<textarea>` behind the same Rust interface.

## Translations

UI strings live in `locales/<lang>/ui.ftl` (keys prefixed `ui-`), next to the catalogs of the
CLI, the error codes and the notifications; the UI uses them through the shared `memex-i18n`
crate. English is the reference. After editing a `.ftl` file:

```sh
touch crates/memex-i18n/src/lib.rs   # catalogs are embedded at compile time
cargo xtask i18n-check
```

Server errors are translated in the browser from `error.code`. The language follows the
browser, then the choice stored on the device (and on the account, for e-mails).

## Security notes

- Note content is untrusted. The reading view is rendered in Rust (`pulldown-cmark`): raw HTML
  is shown as text, links are limited to `http(s)`, `mailto` and paths inside the brain, images
  only load files of the brain, and every attribute is built and escaped by the renderer
  (`src/logic/markdown.rs`, with XSS unit tests). Remote images become links.
- No inline script, no `eval`: the app runs under `script-src 'self' 'wasm-unsafe-eval'`.
- The only HTML injected as-is besides the renderer's output is the search `snippet`, which the
  API returns already escaped.

## Tests

```sh
cd crates/memex-ui && cargo test                 # unit tests of the pure logic (host target)
cd crates/memex-ui && cargo clippy --target wasm32-unknown-unknown -- -D warnings
crates/memex-ui/e2e/run.sh                       # end-to-end, English then French
crates/memex-ui/e2e/run-desktop.sh               # desktop screens against a real local instance
```

`e2e/run.sh` builds the UI and the server, starts a fresh server on a free port with a
temporary data directory for each language, reads the setup key from its log, runs the suites
headless (Playwright + Chromium, which must be installed) and stops the server.
`LANGS=fr`, `SKIP_BUILD=1` and `PROFILE=debug` shorten the loop while developing. Screenshots
of the main screens are written to `e2e/screenshots/` (desktop 1440×900 and phone, both
languages).

In `run.sh` the desktop suite talks to a test double of the app's local instance, which can
force sync states (offline, conflicts, errors). `e2e/run-desktop.sh` runs the same suite
against the real one: the desktop core without a window (`desktop-headless` example of
`memex-desktop`) connected to a real server. The steps that need forced states are skipped
there.

The suites share `e2e/lib.js`:

- `suite.js` — the web UI against the real server;
- `import.js` — importing existing notes (a folder, a `.zip` of a Notion export,
  "Import here"), against a server of its own; the import from the disk in the desktop
  app is a step of `desktop.js` that only runs against the real local instance;
- `desktop.js` — the desktop mode. The local instance of the desktop app is played by
  `desktop-double.js`, a test double that answers `/api/v1/desktop/*` and proxies everything
  else to the test server. Set `DESKTOP_BASE=http://127.0.0.1:<port>` to run against a real
  local instance instead (the steps that force sync states are then skipped);
- `semantic.js` — hybrid search. The screens are first exercised against canned answers that
  follow the API contract, then against the real server when it reports semantic search;
  otherwise that part prints `skipped: backend not available`;
- `hosted.js` — open registration, quotas, sharing by e-mail and the feedback links, against a
  server of its own (opening sign-ups changes what members see of each other). E-mail goes to
  a listener of the script, through a Resend channel whose API address points at it;
- `forgetting.js` — soft forgetting, against a server of its own: archiving a note from the
  explorer, "replaced by", archiving a section or the selected lines from the editor,
  restoring from the reading view, pinning (menu, marks, archiving refused) and the "To sort" view. Notes cannot be aged through the
  API, so that view is shown a list of real notes in place of the server's answer; the
  archive actions go to the server.

## Optional capabilities

The same build serves three situations and discovers which one it is in:

- **Desktop and mobile app.** `GET /api/v1/status` carries `desktop: true`; the UI then reads
  `/api/v1/desktop/state`, shows the onboarding (`/connect`) until the device is linked to a
  server, the sync status in the footer, the conflict resolution and *Settings → This device*.
  On a plain server none of this exists. Inside the shell (`window.__TAURI__`), links that
  leave the app and the update check go through the shell's commands.
- **Semantic search.** The mode switch (hybrid / exact words / by meaning) appears once a
  search answer says `semantic_available: true`; no `mode` parameter is sent before that.
- **Search in a folder.** *Search in this folder*, in the menu of a folder (tree and folder
  page), opens the search page limited to it. The folder is in the address
  (`/search?q=…&folder=Clients/Martin`) and shown as a chip whose cross returns to the whole
  brain. The restriction is applied by the server (`folder` of the search API), never by
  filtering results in the page.
- **Phones.** Below 720 px the layout switches to Home / Graph / More with bottom sheets,
  safe-area padding, pull-to-refresh and a formatting bar above the keyboard.

### Shell commands

Inside the shell the UI calls `window.__TAURI__.core.invoke(name, args)`. Every call is optional:
without the shell, or when a command is rejected, the UI falls back as described.

| Command | Arguments | Answer | Used for | Without it |
|---|---|---|---|---|
| `app_info` | none | `{ version, platform, arch, mobile, self_update, save_file? }` | once at startup; `mobile` hides the local folder and *Open folder*, `self_update: false` replaces the update check with a note | desktop defaults |
| `reveal_path` | `{ path }` | ignored | *Open folder*, with the `path` answered by `POST /desktop/open-folder` | the request alone |
| `pick_folder` | none | a path, or `null` when canceled | *Change…* in the onboarding and in *This device*; the path goes to `POST /desktop/settings` | a typed path |
| `check_for_updates` | none | `{ available, version?, notes? }` | *Check for updates*, answered inline | no button |
| `save_file` | `{ url, name }` (absolute URL) | ignored | saving an attachment on a phone, only when `app_info.save_file` is true | no download action on a phone |
| `open_external` | `{ url }` | ignored | links that leave the app | a new tab |

## Soft forgetting

Nothing is deleted or archived on its own; the app only offers.

- **A note** is archived or restored from its menu (explorer, or the "…" of the note), or
  marked as *replaced by* another note. It stays in the explorer, muted; a button at the top
  of the explorer hides archived notes or shows them again (remembered per device). The note
  shows a banner saying it is archived, or which note replaces it, with a one-click
  *Restore*. Folders cannot be archived.
- **A passage** is archived from the editor: the archive button acts on the selected lines,
  or on the whole section when the cursor is on a heading; on an archived passage the same
  button restores it. Archived passages are shown muted, in the editor and in the reading
  view, where each has a *Restore* button. They are two marker lines in the Markdown
  (`<!-- memex:archived -->` … `<!-- /memex:archived -->`), so they can also be typed or
  removed by hand.
- **Pinned.** *Pin* in the same menus marks a note as never to be forgotten: a pin beside
  its name in the explorer and a *Pinned* mark in its header. A pinned note never appears
  in *To sort*, and *Archive*, *Replaced by…* and *Delete* (of the note or of a folder holding it) answer that it must be unpinned first
  (*Unpin*, same menus). Lines of it can still be archived. An archived note offers
  *Restore*, not *Pin*.
- **Search and graph** leave archived notes and passages out; each has a button to include them.
- **To sort** (activity bar, command palette, phone: *More*) lists the notes of the brain
  that nobody modified or opened for 180 days, with one-click archiving and a multiple
  selection archived as one entry of the history.

The rules about markers live in the `memex-archive` crate, compiled into the app and the
server alike (`src/logic/archive.rs` is the thin layer over it).

## History and diff

The history view (`?history` on a file URL) compares any two versions. The diff is computed in
the browser (`src/logic/diff.rs`: Myers line diff, word-level detail inside changed lines, the
front matter compared apart). Restoring writes the old content as a new version.

## Screens

| | |
|---|---|
| ![History and diff](screenshots/history.png) | ![Search modes](screenshots/search.png) |
| ![Graph](screenshots/graph.png) | ![Desktop onboarding](screenshots/connect.png) |
| ![Conflict resolution](screenshots/conflict.png) | ![Phone: home](screenshots/mobile-home.png) ![Phone: note](screenshots/mobile-note.png) |
