#!/bin/sh
# Sets Codex up to use Memex as long-term memory. Run it from a checkout:
#
#     plugins/codex/install.sh [options]
#
#   --url URL     address of the Memex MCP endpoint (default:
#                 https://app.openmemex.dev/mcp; an address set by an earlier
#                 run is kept unless --url is given again)
#   --agents      also add the Memex guidance to the global AGENTS.md of Codex
#   --hooks       also install a SessionStart hook (only when Codex has no
#                 hooks.json yet; an existing one is never edited)
#   --uninstall   remove what this script installed
#   --yes         do not ask before changing anything
#   --help        show this text
#
# It first prints what it would change. Without --yes it then asks; when it
# cannot ask (no terminal) it stops there, having changed nothing.
#
# What it touches, under $HOME/.agents and ${CODEX_HOME:-$HOME/.codex} only:
#   skills        $HOME/.agents/skills/memex*            (copied)
#   MCP server    config.toml                            (a marked block is appended)
#   --agents      AGENTS.md                              (a marked block is appended)
#   --hooks       hooks.json, memex/session-start.txt    (created)
# A file that exists is copied to <file>.memex-backup-<time> before it is
# edited. The script makes no network request and stores no credential: you
# sign in afterwards with `codex mcp login memex`.
set -eu

URL="https://app.openmemex.dev/mcp"
URL_GIVEN=0
AGENTS=0
HOOKS=0
UNINSTALL=0
YES=0

usage() {
    sed -n '2,/^set -eu$/p' "$0" | sed -e '$d' -e 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
    case "$1" in
        --url)
            [ $# -ge 2 ] || { echo "--url needs an address" >&2; exit 2; }
            URL="$2"
            URL_GIVEN=1
            shift
            ;;
        --url=*)
            URL="${1#--url=}"
            URL_GIVEN=1
            ;;
        --agents) AGENTS=1 ;;
        --hooks) HOOKS=1 ;;
        --uninstall) UNINSTALL=1 ;;
        --yes | -y) YES=1 ;;
        --help | -h) usage; exit 0 ;;
        *) echo "unknown option: $1 (try --help)" >&2; exit 2 ;;
    esac
    shift
done

# The address goes into a TOML string: accept only what a URL is made of.
case "$URL" in
    http://*/mcp | https://*/mcp) ;;
    *) echo "the address must start with http:// or https:// and end with /mcp: $URL" >&2; exit 2 ;;
esac
case "$URL" in
    *[!A-Za-z0-9:/._~%@-]*) echo "the address contains unexpected characters: $URL" >&2; exit 2 ;;
esac

HERE=$(cd "$(dirname "$0")" && pwd)
CODEX_DIR="${CODEX_HOME:-$HOME/.codex}"
SKILLS_DIR="$HOME/.agents/skills"
# Outside the skills folder, where Codex would load a backup as a skill.
BACKUPS_DIR="$HOME/.agents/memex-backups"
CONFIG="$CODEX_DIR/config.toml"
AGENTS_FILE="$CODEX_DIR/AGENTS.md"
HOOKS_FILE="$CODEX_DIR/hooks.json"
HOOK_TEXT="$CODEX_DIR/memex/session-start.txt"
STAMP=$(date +%Y%m%d-%H%M%S)

# The path of the hook text is written into JSON, inside a quoted shell word.
if [ "$HOOKS" = 1 ]; then
    case "$HOOK_TEXT" in
        *[\"\'\\]*) echo "--hooks: unsupported character in $CODEX_DIR" >&2; exit 2 ;;
    esac
fi

CONFIG_BEGIN="# >>> memex (plugins/codex/install.sh) >>>"
CONFIG_END="# <<< memex <<<"
AGENTS_BEGIN="<!-- memex:begin -->"
AGENTS_END="<!-- memex:end -->"

# True when the file has a line equal to the text.
has_line() {
    [ -f "$2" ] && grep -qxF -- "$1" "$2"
}

# A name that is not taken yet, for a backup of $1.
backup_name() {
    candidate="$1-$STAMP"
    n=1
    while [ -e "$candidate" ]; do
        n=$((n + 1))
        candidate="$1-$STAMP-$n"
    done
    echo "$candidate"
}

backup() {
    if [ -f "$1" ]; then
        copy=$(backup_name "$1.memex-backup")
        cp -p "$1" "$copy"
        echo "  backup: $copy"
    fi
}

# Moves an installed skill that differs from the one of this checkout out of
# the skills folder.
set_aside() {
    mkdir -p "$BACKUPS_DIR"
    copy=$(backup_name "$BACKUPS_DIR/$1")
    mv "$SKILLS_DIR/$1" "$copy"
    echo "  backup: $copy"
}

# Removes the lines from the one equal to $1 to the one equal to $2.
remove_block() {
    awk -v begin="$1" -v end="$2" '
        $0 == begin { skip = 1; next }
        skip && $0 == end { skip = 0; next }
        !skip { print }
    ' "$3" > "$3.memex-tmp"
    mv "$3.memex-tmp" "$3"
}

# ----- what would change ---------------------------------------------------

plan=""
note() {
    plan="$plan
  $1"
}

if [ "$UNINSTALL" = 1 ]; then
    for skill in "$HERE"/skills/*/; do
        name=$(basename "$skill")
        [ -d "$SKILLS_DIR/$name" ] && note "remove  $SKILLS_DIR/$name"
    done
    has_line "$CONFIG_BEGIN" "$CONFIG" && note "edit    $CONFIG (remove the memex block; backup kept)"
    has_line "$AGENTS_BEGIN" "$AGENTS_FILE" && note "edit    $AGENTS_FILE (remove the memex block; backup kept)"
    [ -f "$HOOK_TEXT" ] && note "remove  $HOOK_TEXT"
else
    for skill in "$HERE"/skills/*/; do
        name=$(basename "$skill")
        if [ -d "$SKILLS_DIR/$name" ]; then
            if diff -r "$skill" "$SKILLS_DIR/$name" > /dev/null 2>&1; then
                continue
            fi
            note "replace $SKILLS_DIR/$name (the current one is moved to $BACKUPS_DIR)"
        else
            note "create  $SKILLS_DIR/$name"
        fi
    done
    if has_line "$CONFIG_BEGIN" "$CONFIG"; then
        if [ "$URL_GIVEN" = 1 ] && ! grep -qxF -- "url = \"$URL\"" "$CONFIG"; then
            note "edit    $CONFIG (memex block: new address $URL; backup kept)"
        fi
    elif [ -f "$CONFIG" ] && grep -Eq '^[[:space:]]*\[mcp_servers\.("memex"|memex)[].]' "$CONFIG"; then
        echo "note: $CONFIG already has an MCP server named memex; it is left as it is."
    else
        note "edit    $CONFIG (append [mcp_servers.memex] with url = \"$URL\"; backup kept)"
    fi
    if [ "$AGENTS" = 1 ] && ! has_line "$AGENTS_BEGIN" "$AGENTS_FILE"; then
        note "edit    $AGENTS_FILE (append the Memex guidance; backup kept)"
    fi
    if [ "$HOOKS" = 1 ]; then
        if [ -f "$HOOKS_FILE" ]; then
            echo "note: $HOOKS_FILE exists and is left as it is. To add the hook yourself, merge"
            echo "      $HERE/hooks/hooks.json into it and copy hooks/session-start.txt to $HOOK_TEXT."
        else
            note "create  $HOOKS_FILE (SessionStart hook that prints a reminder)"
            note "create  $HOOK_TEXT"
        fi
    fi
fi

if [ -z "$plan" ]; then
    echo "Nothing to change."
    exit 0
fi
echo "This will:$plan"

if [ "$YES" != 1 ]; then
    if [ ! -t 0 ]; then
        echo "Nothing was changed. Run again with --yes to apply."
        exit 0
    fi
    printf 'Proceed? [y/N] '
    read -r answer
    case "$answer" in
        y | Y | yes | YES) ;;
        *) echo "Nothing was changed."; exit 0 ;;
    esac
fi

# ----- apply ---------------------------------------------------------------

if [ "$UNINSTALL" = 1 ]; then
    for skill in "$HERE"/skills/*/; do
        name=$(basename "$skill")
        if [ -d "$SKILLS_DIR/$name" ]; then
            if diff -r "$skill" "$SKILLS_DIR/$name" > /dev/null 2>&1; then
                rm -rf "${SKILLS_DIR:?}/$name"
            else
                # Changed since it was installed: kept.
                set_aside "$name"
            fi
            echo "removed $SKILLS_DIR/$name"
        fi
    done
    if has_line "$CONFIG_BEGIN" "$CONFIG"; then
        backup "$CONFIG"
        remove_block "$CONFIG_BEGIN" "$CONFIG_END" "$CONFIG"
        echo "edited  $CONFIG"
    fi
    if has_line "$AGENTS_BEGIN" "$AGENTS_FILE"; then
        backup "$AGENTS_FILE"
        remove_block "$AGENTS_BEGIN" "$AGENTS_END" "$AGENTS_FILE"
        echo "edited  $AGENTS_FILE"
    fi
    if [ -f "$HOOK_TEXT" ]; then
        rm -f "$HOOK_TEXT"
        rmdir "$CODEX_DIR/memex" 2> /dev/null || true
        echo "removed $HOOK_TEXT"
        if [ -f "$HOOKS_FILE" ]; then
            echo "note: remove the Memex SessionStart entry from $HOOKS_FILE yourself."
        fi
    fi
    echo "Done. The sign-in of Codex to Memex is not removed: revoke it in Memex,"
    echo "Settings > Connected AIs."
    exit 0
fi

mkdir -p "$SKILLS_DIR" "$CODEX_DIR"
for skill in "$HERE"/skills/*/; do
    name=$(basename "$skill")
    if [ -d "$SKILLS_DIR/$name" ]; then
        if diff -r "$skill" "$SKILLS_DIR/$name" > /dev/null 2>&1; then
            continue
        fi
        set_aside "$name"
    fi
    cp -R "$skill" "$SKILLS_DIR/$name"
    echo "wrote   $SKILLS_DIR/$name"
done

write_config=0
if has_line "$CONFIG_BEGIN" "$CONFIG"; then
    if [ "$URL_GIVEN" = 1 ] && ! grep -qxF -- "url = \"$URL\"" "$CONFIG"; then
        backup "$CONFIG"
        remove_block "$CONFIG_BEGIN" "$CONFIG_END" "$CONFIG"
        write_config=1
    fi
elif [ -f "$CONFIG" ] && grep -Eq '^[[:space:]]*\[mcp_servers\.("memex"|memex)[].]' "$CONFIG"; then
    :
else
    backup "$CONFIG"
    write_config=1
fi
if [ "$write_config" = 1 ]; then
    # A table header ends whatever table came before it in the file.
    separator=""
    if [ -s "$CONFIG" ]; then separator=1; fi
    {
        if [ -n "$separator" ]; then echo; fi
        echo "$CONFIG_BEGIN"
        echo "[mcp_servers.memex]"
        echo "url = \"$URL\""
        echo "$CONFIG_END"
    } >> "$CONFIG"
    echo "edited  $CONFIG"
fi

if [ "$AGENTS" = 1 ] && ! has_line "$AGENTS_BEGIN" "$AGENTS_FILE"; then
    backup "$AGENTS_FILE"
    separator=""
    if [ -s "$AGENTS_FILE" ]; then separator=1; fi
    {
        if [ -n "$separator" ]; then echo; fi
        cat "$HERE/AGENTS.md"
    } >> "$AGENTS_FILE"
    echo "edited  $AGENTS_FILE"
fi

if [ "$HOOKS" = 1 ] && [ ! -f "$HOOKS_FILE" ]; then
    mkdir -p "$CODEX_DIR/memex"
    cp "$HERE/hooks/session-start.txt" "$HOOK_TEXT"
    # The same as hooks/hooks.json, with the path of this installation.
    cat > "$HOOKS_FILE" << HOOKS
{
  "hooks": {
    "SessionStart": [
      {
        "matcher": "startup|clear",
        "hooks": [
          {
            "type": "command",
            "command": "cat '$HOOK_TEXT'",
            "timeout": 5
          }
        ]
      }
    ]
  }
}
HOOKS
    echo "wrote   $HOOK_TEXT"
    echo "wrote   $HOOKS_FILE"
    echo "note: Codex runs a new hook only after you reviewed it: type /hooks in Codex."
fi

echo
echo "Done. Next: sign in with"
echo "    codex mcp login memex"
echo "and start a new Codex session."
