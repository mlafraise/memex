#!/usr/bin/env bash
# End-to-end tests of the web UI against a real server.
#
#   ./run.sh            build the UI, then run the suite in English and in French
#   LANGS=fr ./run.sh   one language only
#   SKIP_BUILD=1 ./run.sh   reuse the existing dist/ and server binary
#   PROFILE=debug ./run.sh  build the UI without --release (faster to build)
#
# After the main suite, the `desktop` and `semantic` suites run against the
# same server; parts that need a backend which is not there are reported as
# "skipped: backend not available". The `local` suite (Local mode of the
# apps, on the test double), the `hosted` suite (open registration,
# quotas, sharing by e-mail), the `forgetting` suite (archiving), the
# `encryption` suite (encrypted brains) and the `import` suite (importing
# existing notes) then each run against a server of their own. The
# `integrations` suite (API keys, login links, Memex in a frame of another
# site) runs last, against a server whose configuration turns those on.
#
# Each server is fresh, on a free port, with a temporary data directory;
# the setup key is read from the server log.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../../.." && pwd)"
LANGS="${LANGS:-en fr}"
BIN="$ROOT/target/debug/memex"

if [ -z "${SKIP_BUILD:-}" ]; then
  if [ "${PROFILE:-release}" = "release" ]; then
    (cd "$ROOT" && cargo xtask ui --release)
  else
    (cd "$ROOT" && cargo xtask ui)
  fi
  (cd "$ROOT" && cargo build -p memex-cli)
fi
[ -x "$BIN" ] || { echo "missing $BIN: run cargo build -p memex-cli" >&2; exit 1; }

free_port() {
  node -e 'const s=require("net").createServer();s.listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})'
}

# Starts a server on a free port with a temporary data directory. Sets
# `work`, `port` and `pid`, and `key` to the setup key read from its log.
start_server() {
  work="$(mktemp -d "${TMPDIR:-/tmp}/memex-e2e-XXXXXX")"
  port="$(free_port)"
  # The stand-ins for mail and webhook destinations listen on loopback,
  # which notification channels only reach with the operator's opt-out.
  printf 'data_dir = "%s/data"\nlisten = "127.0.0.1:%s"\nnotify_allow_private = true\n%s' "$work" "$port" "${EXTRA_CONFIG:-}" > "$work/config.toml"
  "$BIN" serve --config "$work/config.toml" > "$work/server.log" 2>&1 &
  pid=$!
  key=""
  for _ in $(seq 1 100); do
    key="$(grep -o 'setup?key=[A-Za-z0-9_-]*' "$work/server.log" 2>/dev/null | head -1 | cut -d= -f2 || true)"
    [ -n "$key" ] && break
    sleep 0.1
  done
  if [ -z "$key" ]; then
    echo "the server did not print a setup key:" >&2
    cat "$work/server.log" >&2
    kill "$pid" 2>/dev/null || true
    exit 1
  fi
}

stop_server() {
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  rm -rf "$work"
}

status=0
for lang in $LANGS; do
  start_server
  echo "== e2e ($lang) on http://127.0.0.1:$port =="
  if ! BASE="http://127.0.0.1:$port" SETUP_KEY="$key" UI_LANG="$lang" WORK="$work" node "$HERE/suite.js"; then
    status=1
    echo "-- server log (tail) --" >&2
    tail -n 30 "$work/server.log" >&2
  else
    # Suites for optional backends reuse the data left by the main suite.
    # Each one probes for its backend and says so when it has to skip.
    for extra in desktop semantic; do
      if ! BASE="http://127.0.0.1:$port" UI_LANG="$lang" WORK="$work" node "$HERE/$extra.js"; then
        status=1
      fi
    done
  fi
  stop_server

  # Local mode signs in several times (a refused password among them): a
  # server of its own keeps it clear of the sign-in rate limit.
  start_server
  if ! BASE="http://127.0.0.1:$port" SETUP_KEY="$key" UI_LANG="$lang" WORK="$work" node "$HERE/local.js"; then
    status=1
    echo "-- server log (tail) --" >&2
    tail -n 30 "$work/server.log" >&2
  fi
  stop_server

  # Hosted mode opens sign-ups, which changes what members see of each
  # other: it gets a server of its own.
  start_server
  if ! BASE="http://127.0.0.1:$port" SETUP_KEY="$key" UI_LANG="$lang" WORK="$work" node "$HERE/hosted.js"; then
    status=1
    echo "-- server log (tail) --" >&2
    tail -n 30 "$work/server.log" >&2
  fi
  stop_server

  # Soft forgetting archives notes, which the other suites do not expect.
  start_server
  if ! BASE="http://127.0.0.1:$port" SETUP_KEY="$key" UI_LANG="$lang" WORK="$work" node "$HERE/forgetting.js"; then
    status=1
    echo "-- server log (tail) --" >&2
    tail -n 30 "$work/server.log" >&2
  fi
  stop_server

  # Encrypted brains change an instance setting and what is on disk.
  start_server
  if ! BASE="http://127.0.0.1:$port" SETUP_KEY="$key" UI_LANG="$lang" WORK="$work" node "$HERE/encryption.js"; then
    status=1
    echo "-- server log (tail) --" >&2
    tail -n 30 "$work/server.log" >&2
  fi
  stop_server

  # Importing existing notes starts with no brain at all.
  start_server
  if ! BASE="http://127.0.0.1:$port" SETUP_KEY="$key" UI_LANG="$lang" WORK="$work" node "$HERE/import.js"; then
    status=1
    echo "-- server log (tail) --" >&2
    tail -n 30 "$work/server.log" >&2
  fi
  stop_server

  # Integration features are off unless the configuration turns them on.
  # The page that frames Memex is served by the suite on another site
  # (`localhost`, where the server is `127.0.0.1`).
  parent_port="$(free_port)"
  EXTRA_CONFIG="$(printf 'api_keys = true\nlogin_links = true\nframe_ancestors = ["http://localhost:%s"]\n' "$parent_port")"
  start_server
  EXTRA_CONFIG=""
  if ! BASE="http://127.0.0.1:$port" SETUP_KEY="$key" UI_LANG="$lang" WORK="$work" PARENT_PORT="$parent_port" node "$HERE/integrations.js"; then
    status=1
    echo "-- server log (tail) --" >&2
    tail -n 30 "$work/server.log" >&2
  fi
  stop_server
done
exit $status
