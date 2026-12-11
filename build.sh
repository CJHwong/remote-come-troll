#!/bin/bash
# Build and sign the native macOS app for local use.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
if [ "$#" -ne 0 ]; then echo "Usage: $0" >&2; exit 2; fi
APP="$HERE/.build/Remote Come Troll.app"

cargo build --manifest-path "$HERE/Cargo.toml" -p rc-troll --bin rc-troll --target-dir "$HERE/target" --release --locked
cargo build --manifest-path "$HERE/Cargo.toml" -p rc-troll-pipe --bin rc-troll-pipe --target-dir "$HERE/target" --release --locked

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$HERE/Cargo.toml" | head -1)"
[ -n "$VERSION" ] || { echo "could not read the workspace version" >&2; exit 1; }

# Sign with a development identity when the machine has one, so the bundle keeps
# a stable identity across rebuilds. CODESIGN_IDENTITY overrides it.
IDENTITY="${CODESIGN_IDENTITY:-}"
if [ -z "$IDENTITY" ]; then
    IDENTITY=$(security find-identity -v -p codesigning 2>/dev/null \
        | sed -n 's/.*"\(Apple Development:.*\)"/\1/p' | head -1)
fi
"$HERE/scripts/app-bundle.sh" \
    "$APP" "$VERSION" \
    "$HERE/target/release/rc-troll" "$HERE/target/release/rc-troll-pipe" \
    "${IDENTITY:--}"
