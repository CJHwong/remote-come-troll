#!/bin/bash
# Validate the source versions without reading any signing material.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
phone=$(sed -n 's/^version: \([^+]*\)+[0-9][0-9]*$/\1/p' apps/phone/pubspec.yaml)
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ || "$phone" != "$version" ]]; then
    echo "The Rust and Android release versions must match." >&2
    exit 1
fi
for manifest in plugins/remote-come-troll/.claude-plugin/plugin.json plugins/remote-come-troll/package.json; do
    if ! grep -q "^ *\"version\": \"$version\"" "$manifest"; then
        echo "$manifest must carry version $version." >&2
        exit 1
    fi
done
if [[ $# -gt 0 && "$1" != "v$version" ]]; then
    echo "Expected the tag v$version for this source tree." >&2
    exit 1
fi
printf '%s\n' "$version"
