#!/bin/bash
# Run inside a disposable macOS signing job.
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
version=$(bash scripts/check-release.sh "$GITHUB_REF_NAME")
tmp=$(mktemp -d)
chain="$tmp/release.keychain-db"
cleanup() {
    security delete-keychain "$chain" >/dev/null 2>&1 || true
    rm -rf "$tmp"
}
trap cleanup EXIT
password=$(openssl rand -hex 24)
printf '%s' "$MACOS_CERTIFICATE_BASE64" | base64 -D > "$tmp/release.p12"
security create-keychain -p "$password" "$chain"
security unlock-keychain -p "$password" "$chain"
security set-keychain-settings -lut 3600 "$chain"
security import "$tmp/release.p12" -P "$MACOS_CERTIFICATE_PASSWORD" -k "$chain" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$chain" >/dev/null
security list-keychains -d user -s "$chain"
rm "$tmp/release.p12"
unset MACOS_CERTIFICATE_BASE64 MACOS_CERTIFICATE_PASSWORD
if [[ -n "${APPLE_API_KEY_BASE64:-}" ]]; then
    printf '%s' "$APPLE_API_KEY_BASE64" | base64 -D > "$tmp/key.p8"
    xcrun notarytool store-credentials release --keychain "$chain" \
        --key "$tmp/key.p8" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER"
    export NOTARY_PROFILE=release NOTARY_KEYCHAIN="$chain"
    unset APPLE_API_KEY_BASE64 APPLE_API_KEY_ID APPLE_API_ISSUER
    rm "$tmp/key.p8"
fi
bash scripts/release.sh
codesign --verify --deep --strict ".build/Remote Come Troll.app"
codesign --verify --strict ".build/Remote Come Troll $version.dmg"
# lipo on macOS 27 refuses more than one architecture in one call.
for arch in arm64 x86_64; do
    lipo ".build/Remote Come Troll.app/Contents/Helpers/rc-troll-deploy" -verify_arch "$arch"
done
mkdir -p dist
mv ".build/Remote Come Troll $version.dmg" "dist/remote-come-troll-$version-macos-universal.dmg"
