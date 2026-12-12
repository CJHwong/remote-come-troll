#!/bin/bash
# Build a universal, signed, optionally notarized DMG.
#
# Required: CODESIGN_IDENTITY set to a "Developer ID Application" identity.
# Optional: NOTARY_PROFILE, the keychain profile made by
#   xcrun notarytool store-credentials <profile> --apple-id ... --team-id ... --password ...
# Without NOTARY_PROFILE the app and DMG are signed, and notarization is skipped.
set -euo pipefail

HERE="$(cd "$(dirname "$0")/.." && pwd)"
APP="$HERE/.build/Remote Come Troll.app"
UNIVERSAL="$HERE/.build/universal"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$HERE/Cargo.toml" | head -1)"
[ -n "$VERSION" ] || { echo "could not read the workspace version" >&2; exit 1; }
IDENTITY="${CODESIGN_IDENTITY:-}"
case "$IDENTITY" in
    "Developer ID Application: "*) ;;
    *) echo "CODESIGN_IDENTITY must name a Developer ID Application identity." >&2; exit 2 ;;
esac
if ! security find-identity -v -p codesigning | grep -F "\"$IDENTITY\"" >/dev/null; then
    echo "The requested Developer ID Application identity is unavailable." >&2
    exit 2
fi

rustup target add aarch64-apple-darwin x86_64-apple-darwin
for target in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --manifest-path "$HERE/Cargo.toml" --release --locked --target "$target" \
        -p rc-troll --bin rc-troll
    cargo build --manifest-path "$HERE/Cargo.toml" --release --locked --target "$target" \
        -p rc-troll-pipe --bin rc-troll-pipe
done

mkdir -p "$UNIVERSAL"
lipo -create \
    "$HERE/target/aarch64-apple-darwin/release/rc-troll" \
    "$HERE/target/x86_64-apple-darwin/release/rc-troll" \
    -output "$UNIVERSAL/rc-troll"
lipo -create \
    "$HERE/target/aarch64-apple-darwin/release/rc-troll-pipe" \
    "$HERE/target/x86_64-apple-darwin/release/rc-troll-pipe" \
    -output "$UNIVERSAL/rc-troll-pipe"

"$HERE/scripts/app-bundle.sh" \
    "$APP" "$VERSION" "$UNIVERSAL/rc-troll" "$UNIVERSAL/rc-troll-pipe" \
    "$IDENTITY" 1

if [ -n "${NOTARY_PROFILE:-}" ]; then
    notary=(--keychain-profile "$NOTARY_PROFILE")
    if [[ -n "${NOTARY_KEYCHAIN:-}" ]]; then
        notary+=(--keychain "$NOTARY_KEYCHAIN")
    fi
    ZIP="$HERE/.build/Remote Come Troll $VERSION.zip"
    ditto -c -k --keepParent "$APP" "$ZIP"
    xcrun notarytool submit "$ZIP" "${notary[@]}" --wait
    xcrun stapler staple "$APP"
else
    echo "NOTARY_PROFILE is not set; skipping the app notarization."
fi

DMG="$HERE/.build/Remote Come Troll $VERSION.dmg"
hdiutil create -volname "Remote Come Troll $VERSION" -srcfolder "$APP" \
    -ov -format UDZO "$DMG" >/dev/null
codesign --force --sign "$IDENTITY" --timestamp "$DMG"

if [ -n "${NOTARY_PROFILE:-}" ]; then
    xcrun notarytool submit "$DMG" "${notary[@]}" --wait
    xcrun stapler staple "$DMG"
fi

echo "release: $DMG"
