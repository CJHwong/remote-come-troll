#!/bin/bash
# Assemble and sign one Remote Come Troll.app from two binaries.
#
# usage: app-bundle.sh APP VERSION RC_TROLL_BIN RC_TROLL_PIPE_BIN IDENTITY [HARDENED]
# HARDENED=1 adds the hardened runtime and a secure timestamp, which notarization needs.
set -euo pipefail

if [ "$#" -lt 5 ]; then
    echo "usage: $0 APP VERSION RC_TROLL_BIN RC_TROLL_PIPE_BIN IDENTITY [HARDENED]" >&2
    exit 2
fi

HERE="$(cd "$(dirname "$0")/.." && pwd)"
APP="$1"
VERSION="$2"
RC_TROLL="$3"
PIPE="$4"
IDENTITY="$5"
HARDENED="${6:-}"

for binary in "$RC_TROLL" "$PIPE"; do
    [ -x "$binary" ] || { echo "missing executable: $binary" >&2; exit 1; }
done

mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$APP/Contents/Helpers"
# A signed application executable refers to the enclosing Info.plist. The
# identical build also needs a standalone signature for SSH and hook copies.
DEPLOY="$APP/Contents/Helpers/rc-troll-deploy"
cp "$RC_TROLL" "$DEPLOY.new"
mv "$DEPLOY.new" "$DEPLOY"
cp "$RC_TROLL" "$APP/Contents/MacOS/rc-troll.new"
mv "$APP/Contents/MacOS/rc-troll.new" "$APP/Contents/MacOS/rc-troll"
cp "$PIPE" "$APP/Contents/MacOS/rc-troll-pipe.new"
mv "$APP/Contents/MacOS/rc-troll-pipe.new" "$APP/Contents/MacOS/rc-troll-pipe"

# The CLI embeds these same files for checkout-free SSH deployments.
MARKET="$APP/Contents/Resources/marketplace"
mkdir -p "$MARKET/.claude-plugin" "$MARKET/plugins"
# Incremental builds can reuse a bundle made before streaming moved into Rust.
obsolete="$APP/Contents/Resources/stream-events.py"
if [ -f "$obsolete" ]; then rm "$obsolete"; fi
cp "$HERE/.claude-plugin/marketplace.json" "$MARKET/.claude-plugin/"
ditto "$HERE/plugins/remote-come-troll" "$MARKET/plugins/remote-come-troll"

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

# The plan usage widget needs an App Group, and an App Group needs a team. The
# team id is the organizational unit of the signing certificate. An ad hoc
# build has no team, so it ships without the widget.
GROUP=""
if [ "$IDENTITY" != "-" ]; then
    TEAM="$(security find-certificate -c "$IDENTITY" -p 2>/dev/null \
        | openssl x509 -noout -subject -nameopt sep_multiline,utf8 2>/dev/null \
        | sed -n 's/^ *OU=//p' | head -1)"
    if [ -n "$TEAM" ]; then
        GROUP="$TEAM.io.github.cjhwong.remotecometroll"
    else
        echo "no team id in the certificate for $IDENTITY, so no widget" >&2
    fi
fi
# macOS keys its widget gallery cache on the build number. Derive it from the
# widget sources, so a rebuild that changes nothing keeps the same number, and
# an edit to the widget still clears the gallery cache. A changed number makes
# a running chronod reject new timelines until it reloads the extension record.
BUILD_HASH="$(cd "$HERE" && cat \
    crates/macos/widget/Snapshot.swift \
    crates/macos/widget/Views.swift \
    crates/macos/widget/Dashboard.swift \
    crates/macos/widget/Widget.swift \
    crates/macos/assets/logos/*.svg \
    | shasum -a 256 | cut -c1-8)"
BUILD="$(( 0x$BUILD_HASH % 900000000 + 100000000 ))"
GROUP_ENTRY=""
if [ -n "$GROUP" ]; then
    GROUP_ENTRY="<key>RCTrollAppGroup</key><string>$GROUP</string>"
fi

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>rc-troll</string>
    <key>CFBundleIdentifier</key><string>io.github.cjhwong.remotecometroll</string>
    <key>CFBundleName</key><string>Remote Come Troll</string>
    <key>CFBundleDisplayName</key><string>Remote Come Troll</string>
    <key>CFBundleIconFile</key><string>AppIcon</string>
    <key>CFBundleVersion</key><string>$BUILD</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$VERSION</string>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleLocalizations</key><array><string>en</string><string>zh-TW</string></array>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>NSAppleEventsUsageDescription</key><string>Remote Come Troll finds and selects the terminal tab for the session you open.</string>
    <key>LSUIElement</key><true/>
    $GROUP_ENTRY
</dict>
</plist>
PLIST

# A localized bundle shows its own name in Finder and its own permission text.
mkdir -p "$APP/Contents/Resources/zh-TW.lproj"
cat > "$APP/Contents/Resources/zh-TW.lproj/InfoPlist.strings" <<'STRINGS'
"CFBundleDisplayName" = "遠端來戳";
"CFBundleName" = "遠端來戳";
"NSAppleEventsUsageDescription" = "遠端來戳會尋找並選取你開啟的工作階段對應的終端機分頁。";
STRINGS

WIDGET="$APP/Contents/PlugIns/RcTrollUsage.appex"
RELOADER="$APP/Contents/Frameworks/libRcTrollWidgets.dylib"
if [ -n "$GROUP" ]; then
    # shellcheck disable=SC2046 # one argument per architecture
    "$HERE/scripts/widget-build.sh" "$APP" "$GROUP" $(lipo -archs "$RC_TROLL")
else
    "$HERE/scripts/widget-build.sh" --check
    # An earlier signed build in the same folder left these behind.
    if [ -d "$WIDGET" ]; then rm -r "$WIDGET"; fi
    if [ -f "$RELOADER" ]; then rm "$RELOADER"; fi
fi

SIGN=(codesign --force --sign "$IDENTITY")
if [ "$HARDENED" = "1" ]; then
    SIGN+=(--options runtime --timestamp)
fi
"${SIGN[@]}" --identifier io.github.cjhwong.remotecometroll.deploy "$DEPLOY"
"${SIGN[@]}" "$APP/Contents/MacOS/rc-troll-pipe"
if [ -n "$GROUP" ]; then
    ENTITLEMENTS="$(mktemp -d)"
    group_entitlements() {
        cat <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    $1
    <key>com.apple.security.application-groups</key><array><string>$GROUP</string></array>
</dict>
</plist>
PLIST
    }
    # The widget runs in a sandbox and reads only the group folder.
    group_entitlements "<key>com.apple.security.app-sandbox</key><true/>" > "$ENTITLEMENTS/widget.plist"
    group_entitlements "" > "$ENTITLEMENTS/app.plist"
    "${SIGN[@]}" "$RELOADER"
    "${SIGN[@]}" --entitlements "$ENTITLEMENTS/widget.plist" "$WIDGET"
    "${SIGN[@]}" --entitlements "$ENTITLEMENTS/app.plist" "$APP"
    rm "$ENTITLEMENTS/widget.plist" "$ENTITLEMENTS/app.plist"
    rmdir "$ENTITLEMENTS"
else
    "${SIGN[@]}" "$APP"
fi
codesign --verify --strict --deep "$APP"
codesign --verify --strict "$DEPLOY"
echo "built: $APP"
