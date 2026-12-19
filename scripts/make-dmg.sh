#!/bin/bash
# Usage: scripts/make-dmg.sh APP VOLUME DMG
# Writes a compressed DMG with APP at the root of a volume named VOLUME.
#
# macOS 26 and later deprecate `hdiutil create` in favour of `diskutil image`.
# `diskutil image create from` copies a folder's contents, not the folder, so
# the app goes into a staging folder first. Older macOS, such as the macos-15
# CI runner, has no `diskutil image` and keeps `hdiutil`.
set -euo pipefail

if [ $# -ne 3 ]; then
    echo "usage: scripts/make-dmg.sh APP VOLUME DMG" >&2
    exit 2
fi
APP="$1"
VOLUME="$2"
DMG="$3"
[ -d "$APP" ] || { echo "make-dmg: no app at $APP" >&2; exit 1; }

if ! diskutil image create from --help >/dev/null 2>&1; then
    hdiutil create -volname "$VOLUME" -srcfolder "$APP" -ov -format UDZO "$DMG" >/dev/null
    exit 0
fi

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/rc-troll-dmg.XXXXXX")"
trap '/bin/rm -r "$STAGE"' EXIT
# ditto keeps the code signature, extended attributes and symbolic links.
ditto "$APP" "$STAGE/$(basename "$APP")"
/bin/rm -f "$DMG"
diskutil image create from --format UDZO --volumeName "$VOLUME" "$STAGE" "$DMG" >/dev/null
