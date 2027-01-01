#!/bin/bash
# Set the release version in every file that carries it, and date the changelog.
#
#   bash scripts/bump-version.sh X.Y.Z
set -euo pipefail
cd "$(dirname "$0")/.."

next="${1:-}"
if [[ ! "$next" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "usage: bump-version.sh X.Y.Z" >&2
    exit 2
fi
old=$(bash scripts/check-release.sh)
if [ "$old" = "$next" ]; then
    echo "The source is already at $next." >&2
    exit 1
fi
notes=$(awk '/^## \[Unreleased\]/ { on = 1; next } /^## \[/ { on = 0 } on && NF' CHANGELOG.md)
if [ -z "$notes" ]; then
    echo "CHANGELOG.md has nothing under [Unreleased]." >&2
    exit 1
fi

export OLD="$old" NEXT="$next"
# Only the workspace version and path dependencies. A third-party crate can share the number.
perl -pi -e 's/version = "\Q$ENV{OLD}\E"/version = "$ENV{NEXT}"/ if /^version = / || /path = "/' \
    Cargo.toml crates/*/Cargo.toml
perl -pi -e 's/^version: \Q$ENV{OLD}\E\+(\d+)$/"version: $ENV{NEXT}+" . ($1 + 1)/e' apps/phone/pubspec.yaml
perl -pi -e 's/^(\s*"version": )"\Q$ENV{OLD}\E"/$1"$ENV{NEXT}"/' \
    plugins/remote-come-troll/.claude-plugin/plugin.json plugins/remote-come-troll/package.json
TODAY=$(date +%F) perl -pi -e 's/^## \[Unreleased\]$/## [Unreleased]\n\n## [$ENV{NEXT}] - $ENV{TODAY}/' CHANGELOG.md
cargo update --workspace --quiet
bash scripts/check-release.sh "v$next" >/dev/null
echo "$old -> $next"
