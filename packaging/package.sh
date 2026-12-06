#!/bin/sh
# Packages a built memex binary as a release archive.
#
#   packaging/package.sh <binary> <version> <target> <output-dir>
#
# Produces, in <output-dir>:
#   memex-<version>-<target>.tar.gz          the archive (binary, LICENSE, NOTICE, README)
#   memex-<version>-<target>.tar.gz.sha256   its checksum, checked by install.sh
#
# The archive layout is what install.sh and the self-updater expect: a single
# top-level directory containing an executable named `memex`. Signing
# (`.minisig`) is a separate step of the release workflow.

set -eu

if [ "$#" -ne 4 ]; then
    echo "usage: $0 <binary> <version> <target> <output-dir>" >&2
    exit 2
fi

binary="$1"
version="${2#v}"
target="$3"
out="$4"

[ -f "$binary" ] || { echo "no such binary: $binary" >&2; exit 1; }

root=$(cd "$(dirname "$0")/.." && pwd)
name="memex-$version-$target"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

mkdir -p "$work/$name" "$out"
cp "$binary" "$work/$name/memex"
chmod 0755 "$work/$name/memex"
for doc in LICENSE NOTICE README.md; do
    if [ -f "$root/$doc" ]; then
        cp "$root/$doc" "$work/$name/$doc"
    fi
done

# Reproducible where the tools allow it: fixed owner, sorted names.
tar -C "$work" --owner=0 --group=0 --numeric-owner --sort=name -czf "$out/$name.tar.gz" "$name" 2>/dev/null ||
    tar -C "$work" -czf "$out/$name.tar.gz" "$name"

(
    cd "$out"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$name.tar.gz" >"$name.tar.gz.sha256"
    else
        shasum -a 256 "$name.tar.gz" >"$name.tar.gz.sha256"
    fi
)

echo "$out/$name.tar.gz"
