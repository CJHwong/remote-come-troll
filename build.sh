#!/bin/bash
# Build and sign the native macOS app.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
if [ "$#" -ne 0 ]; then echo "Usage: $0" >&2; exit 2; fi
APP="$HERE/.build/Remote Come Troll.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cargo build --manifest-path "$HERE/Cargo.toml" -p rc-troll --bin rc-troll --target-dir "$HERE/target" --release --locked
cp "$HERE/target/release/rc-troll" "$APP/Contents/MacOS/rc-troll.new"
mv "$APP/Contents/MacOS/rc-troll.new" "$APP/Contents/MacOS/rc-troll"

# The dumbpipe listener is a second executable. The server looks for it beside
# its own binary, and signing the app signs this helper too.
cargo build --manifest-path "$HERE/Cargo.toml" -p rc-troll-pipe --bin rc-troll-pipe --target-dir "$HERE/target" --release --locked
cp "$HERE/target/release/rc-troll-pipe" "$APP/Contents/MacOS/rc-troll-pipe.new"
mv "$APP/Contents/MacOS/rc-troll-pipe.new" "$APP/Contents/MacOS/rc-troll-pipe"

# The app icon is the project logo drawn full bleed, because macOS frames an icon
# that carries its own rounded corners. macOS wants an icns with fixed sizes.
WORK="$(mktemp -d)"
ICONSET="$WORK/AppIcon.iconset"
mkdir "$ICONSET"
for size in 16 32 128 256 512; do
    sips -s format png -z "$size" "$size" "$HERE/apps/phone/assets/logo.png" \
        --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -s format png -z "$double" "$double" "$HERE/apps/phone/assets/logo.png" \
        --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"
rm "$ICONSET"/*.png
rmdir "$ICONSET" "$WORK"

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>rc-troll</string>
    <key>CFBundleIdentifier</key><string>io.github.cjhwong.remotecometroll</string>
    <key>CFBundleName</key><string>Remote Come Troll</string>
    <key>CFBundleDisplayName</key><string>Remote Come Troll</string>
    <key>CFBundleIconFile</key><string>AppIcon</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>1.0</string>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>NSAppleEventsUsageDescription</key><string>Remote Come Troll finds and selects the terminal tab for the session you open.</string>
    <key>LSUIElement</key><true/>
</dict>
</plist>
PLIST

# Sign with a development identity when the machine has one, so the bundle keeps
# a stable identity across rebuilds. CODESIGN_IDENTITY overrides it.
IDENTITY="${CODESIGN_IDENTITY:-}"
if [ -z "$IDENTITY" ]; then
    IDENTITY=$(security find-identity -v -p codesigning 2>/dev/null \
        | sed -n 's/.*"\(Apple Development:.*\)"/\1/p' | head -1)
fi
codesign --force --sign "${IDENTITY:--}" "$APP"
codesign --verify --strict "$APP"
echo "built: $APP"
