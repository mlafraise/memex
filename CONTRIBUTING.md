# Contributing to Memex

Thanks for wanting to help. This page explains how to get a working
checkout, what a change needs before it can be merged, and how the project
is organized.

## Ground rules

- **English first.** Code, comments, commit messages, issues and
  documentation are in English. The interface is translated (see below).
- **Security issues are not public issues.** See [SECURITY.md](SECURITY.md).
- **License and CLA.** Memex is open source under the
  [Apache License 2.0](LICENSE) (`Apache-2.0`). Before a pull
  request can be merged you must sign the
  [Contributor License Agreement](CLA.md): you keep the copyright on your
  contribution and grant the project the right to distribute it under the
  project's license and to relicense it, including under commercial terms.
  A bot asks you to sign on your first pull request (see below).
- Be kind. See the [code of conduct](CODE_OF_CONDUCT.md).

## Getting started

You need Rust (stable) with the `wasm32-unknown-unknown` target and
`wasm-bindgen-cli`:

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
```

Build the web UI, then the server:

```bash
cargo xtask ui
cargo build -p memex-cli
```

Run a throwaway instance:

```bash
printf 'data_dir = "./data"\nlisten = "127.0.0.1:8787"\n' > config.toml
./target/debug/memex serve --config config.toml
```

The log prints a first-time setup link. In debug builds the UI is read from
`crates/memex-ui/dist` at runtime, so after `cargo xtask ui` a browser
refresh is enough.

Node is only needed to rebuild the CodeMirror bundle
(`crates/memex-ui/editor`, see [docs/ui.md](docs/ui.md)) and to run the
MCP and browser test suites.

## Before you open a pull request

```bash
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

If you touched the web UI:

```bash
cd crates/memex-ui && cargo fmt && cargo test
cd crates/memex-ui && cargo clippy --target wasm32-unknown-unknown -- -D warnings
crates/memex-ui/e2e/run.sh
```

If you touched MCP or OAuth:

```bash
tests/mcp-interop/run.sh
cargo build -p memex-desktop --example desktop-headless && tests/mcp-interop/run-local.sh
```

CI runs all of the above.

Workflows under `.github/workflows` use third-party actions pinned to a
full commit, with the version in a comment (`uses: owner/action@<sha> # v1.2.3`):
a tag can be moved, a commit cannot. Dependabot proposes the updates
(`.github/dependabot.yml`), for the actions and for the three `Cargo.lock`
files. Each workflow starts from `permissions: contents: read` and a job
asks for more only where it publishes. `audit.yml` runs `cargo audit` on
the three lockfiles every week and whenever one changes.

## What a good change looks like

- **One purpose per pull request**, with tests. A bug fix comes with a test
  that fails without it.
- **Anything that touches a brain goes through `memex-service`.** That
  crate is the single place where rights are checked; REST, MCP and sync
  are thin adapters over it. Do not read or write the store or the disk
  from a handler.
- **A path the caller cannot read is "not found"**, never "forbidden", and
  that includes search hits, links, history and events. If your change
  returns data about a path, ask what a guest with access to one folder
  would learn from it.
- **Errors carry a stable code** (`error-…`) that clients translate; add it
  to `locales/*/errors.ftl`.
- **No new runtime dependency on external services.** Memex is self-hosted
  and must work offline once installed.
- Record design decisions that are not obvious from the code in
  [docs/decisions.md](docs/decisions.md).

## Translations

Strings live in `locales/<lang>/*.ftl` ([Fluent](https://projectfluent.org)).
English is the reference. Every key must exist in every language; a test
(`cargo xtask i18n-check`) fails otherwise.

To add a language, copy `locales/en` to `locales/<code>`, translate it, and
add the code to `LANGS` in `crates/memex-i18n/src/lib.rs`.

## Where things are

| You want to change… | Look in |
|---|---|
| Who may do what | `crates/memex-core/src/perm.rs`, `crates/memex-service` |
| The database schema | `crates/memex-store/src/schema.rs` (append a migration, never edit one) |
| An API endpoint | `crates/memex-api/src/routes`, and document it in `docs/api.md` |
| An MCP tool | `crates/memex-mcp/src/server.rs`, `docs/mcp.md` |
| A notification provider | `crates/memex-notify/src/providers` (one file per provider) |
| The installer | `crates/memex-cli/src/setup`, `install.sh` |
| The web UI | `crates/memex-ui`, `docs/ui.md` |

## Signing the CLA

When you open your first pull request, the CLA Assistant bot comments with
a link to [CLA.md](CLA.md) and asks you to reply with:

> I have read the CLA Document and I hereby sign the CLA

The signature is remembered for later pull requests. If you contribute on
behalf of your employer, make sure you are allowed to.

## Commit messages

Imperative mood, a short subject line, and a body that says why when it is
not obvious.

## Releases

See [docs/release.md](docs/release.md).
