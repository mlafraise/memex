#!/usr/bin/env bash
# The desktop suite against a real local instance (the desktop core without
# a window) connected to a real server, instead of the test double.
#
#   ./run-desktop.sh            English and French
#   LANGS=fr ./run-desktop.sh   one language only
#   SKIP_BUILD=1 ./run-desktop.sh   reuse the existing dist/ and binaries
#
# The steps that force sync states drive the test double and are skipped
# here; run.sh covers them.
#
# Local mode comes last (local.js), in two runs with a restart of the app
# in between: what was created without a server must still be there, and
# is then handed to the server. There an MCP client goes through the
# device's endpoint for AI assistants; the tunnel is played by a stand-in
# for cloudflared, so nothing here reaches the internet.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../../.." && pwd)"
LANGS="${LANGS:-en fr}"
SERVER="$ROOT/target/debug/memex"
DESKTOP="$ROOT/target/debug/examples/desktop-headless"

if [ -z "${SKIP_BUILD:-}" ]; then
  (cd "$ROOT" && cargo xtask ui && cargo build -p memex-cli && cargo build -p memex-desktop --example desktop-headless)
fi
for bin in "$SERVER" "$DESKTOP"; do
  [ -x "$bin" ] || { echo "missing $bin" >&2; exit 1; }
done

free_port() {
  node -e 'const s=require("net").createServer();s.listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})'
}

# Waits for the first match of a pattern in a log file and prints it.
wait_for() {
  local found=""
  for _ in $(seq 1 100); do
    found="$(grep -o "$1" "$2" 2>/dev/null | head -1 || true)"
    [ -n "$found" ] && break
    sleep 0.1
  done
  printf '%s' "$found"
}

# Local mode signs in several times (a refused password among them), after
# the desktop suite did: the server starts again over the same data, which
# keeps the run clear of the sign-in rate limit.
restart_server() {
  kill "$server_pid" 2>/dev/null || true
  wait "$server_pid" 2>/dev/null || true
  "$SERVER" serve --config "$work/config.toml" > "$work/server-2.log" 2>&1 &
  server_pid=$!
  for _ in $(seq 1 100); do
    if node -e 'fetch(process.argv[1]).then((r)=>process.exit(r.ok?0:1),()=>process.exit(1))' \
        "http://127.0.0.1:$port/api/v1/status"; then
      return 0
    fi
    sleep 0.1
  done
  return 1
}

status=0
for lang in $LANGS; do
  work="$(mktemp -d "${TMPDIR:-/tmp}/memex-e2e-desktop-XXXXXX")"
  port="$(free_port)"
  printf 'data_dir = "%s/data"\nlisten = "127.0.0.1:%s"\nnotify_allow_private = true\n' "$work" "$port" > "$work/config.toml"
  "$SERVER" serve --config "$work/config.toml" > "$work/server.log" 2>&1 &
  server_pid=$!
  # The test server is plain HTTP on loopback, hence --allow-insecure. It
  # also stands in for the official instance ("Hosted by OpenMemex"), which
  # no test may depend on.
  # A stand-in for cloudflared: no test opens a real tunnel.
  mkdir -p "$work/tools"
  cat > "$work/tools/cloudflared" <<'FAKE'
#!/bin/sh
echo "INF |  https://fake-$$.trycloudflare.com  |" >&2
echo "INF Registered tunnel connection connIndex=0" >&2
exec sleep 600
FAKE
  chmod +x "$work/tools/cloudflared"
  "$DESKTOP" "$work/app" "$work/brains" --allow-insecure --hosted-url "http://127.0.0.1:$port" \
    --cloudflared "$work/tools/cloudflared" > "$work/desktop.log" 2>&1 &
  desktop_pid=$!
  key="$(wait_for 'setup?key=[A-Za-z0-9_-]*' "$work/server.log" | cut -d= -f2)"
  entry="$(wait_for 'http://127[^ ]*' "$work/desktop.log")"
  if [ -z "$key" ] || [ -z "$entry" ]; then
    echo "the server or the local instance did not start:" >&2
    tail -n 20 "$work/server.log" "$work/desktop.log" >&2
    kill "$server_pid" "$desktop_pid" 2>/dev/null || true
    exit 1
  fi
  echo "== desktop e2e ($lang): local instance in front of http://127.0.0.1:$port =="
  # The main suite creates the account and the notes the desktop suite expects.
  if ! BASE="http://127.0.0.1:$port" SETUP_KEY="$key" UI_LANG="$lang" WORK="$work" node "$HERE/suite.js" > "$work/suite.log" 2>&1; then
    status=1
    tail -n 20 "$work/suite.log" >&2
  elif ! BASE="http://127.0.0.1:$port" DESKTOP_BASE="$entry" DESKTOP_FOLDER="$work/brains" \
      DESKTOP_NOTES="$work/notes" UI_LANG="$lang" WORK="$work" node "$HERE/desktop.js"; then
    status=1
    tail -n 20 "$work/desktop.log" >&2
  elif ! restart_server || ! BASE="http://127.0.0.1:$port" DESKTOP_BASE="$entry" PHASE=first UI_LANG="$lang" \
      WORK="$work" node "$HERE/local.js"; then
    status=1
    tail -n 20 "$work/desktop.log" >&2
  else
    # Quit and start the app again over the same folders.
    kill "$desktop_pid" 2>/dev/null || true
    wait "$desktop_pid" 2>/dev/null || true
    "$DESKTOP" "$work/app" "$work/brains" --allow-insecure --hosted-url "http://127.0.0.1:$port" \
      --cloudflared "$work/tools/cloudflared" > "$work/desktop-2.log" 2>&1 &
    desktop_pid=$!
    entry="$(wait_for 'http://127[^ ]*' "$work/desktop-2.log")"
    if [ -z "$entry" ] || ! BASE="http://127.0.0.1:$port" DESKTOP_BASE="$entry" PHASE=restart UI_LANG="$lang" \
        WORK="$work" node "$HERE/local.js"; then
      status=1
      tail -n 20 "$work/desktop-2.log" >&2
    fi
  fi
  kill "$server_pid" "$desktop_pid" 2>/dev/null || true
  wait "$server_pid" "$desktop_pid" 2>/dev/null || true
  rm -rf "$work"
done
exit $status
