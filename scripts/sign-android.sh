#!/bin/bash
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
version=$(bash scripts/check-release.sh "$GITHUB_REF_NAME")
properties=apps/phone/android/key.properties
if [[ -e "$properties" || -L "$properties" ]]; then
    echo "Refusing to overwrite local Android signing settings." >&2
    exit 1
fi
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"; rm -f "$properties"' EXIT
printf '%s' "$ANDROID_KEYSTORE_BASE64" | base64 --decode > "$tmp/release.jks"
python3 - "$properties" "$tmp/release.jks" <<'PY'
import os
import sys

def escape(s):
    data = s.encode('utf-16-be')
    return ''.join('\\u' + data[i:i+2].hex() for i in range(0, len(data), 2))
values = dict(storeFile=sys.argv[2], storePassword=os.environ["ANDROID_STORE_PASSWORD"],
              keyAlias=os.environ["ANDROID_KEY_ALIAS"], keyPassword=os.environ["ANDROID_KEY_PASSWORD"])
with open(sys.argv[1], "x", encoding="ascii") as f:
    for key, value in values.items():
        f.write(f"{key}={escape(value)}\n")
PY
unset ANDROID_KEYSTORE_BASE64 ANDROID_STORE_PASSWORD ANDROID_KEY_ALIAS ANDROID_KEY_PASSWORD
(cd apps/phone && flutter build apk --release --target-platform android-arm64 --no-pub)
mkdir -p dist
apk="dist/remote-come-troll-$version-android-arm64.apk"
cp apps/phone/build/app/outputs/flutter-apk/app-release.apk "$apk"
signer=$(find "$ANDROID_HOME/build-tools" -name apksigner -type f | sort -V | tail -1)
"$signer" verify --print-certs "$apk"
