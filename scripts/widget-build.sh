#!/bin/bash
# Compile the plan usage widget and its reload library into an app bundle.
#
# usage: widget-build.sh APP GROUP ARCH...
#   GROUP  the App Group, the team id followed by the app id.
#   ARCH   arm64 or x86_64. Pass the architectures of the app executable.
# usage: widget-build.sh --check
#   Only type-check the Swift sources. A build with no team identity runs this,
#   so the sources cannot rot.
set -euo pipefail

HERE="$(cd "$(dirname "$0")/.." && pwd)"
SRC="$HERE/crates/macos/widget"
LOGOS="$HERE/crates/macos/assets/logos"
TARGET_OS=macos14.0
WIDGET=(Snapshot.swift Views.swift Dashboard.swift Widget.swift)

if [ "${1:-}" = "--check" ]; then
    (cd "$SRC" && swiftc -typecheck -parse-as-library -target "arm64-apple-$TARGET_OS" "${WIDGET[@]}")
    (cd "$SRC" && swiftc -typecheck -parse-as-library -target "arm64-apple-$TARGET_OS" Reloader.swift)
    # Decode the fixture and draw every size, so a broken face fails here.
    WORK="$(mktemp -d)"
    (cd "$SRC" && swiftc -target "arm64-apple-$TARGET_OS" Snapshot.swift Views.swift Dashboard.swift preview/main.swift -o "$WORK/preview")
    "$WORK/preview" "$SRC/preview/sample.json" "$LOGOS" "$WORK" >/dev/null
    rm "${WORK:?}"/*
    rmdir "$WORK"
    exit 0
fi
if [ "$#" -lt 3 ]; then
    echo "usage: $0 APP GROUP ARCH... | $0 --check" >&2
    exit 2
fi
APP="$1"
GROUP="$2"
shift 2
VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP/Contents/Info.plist")"
BUILD="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$APP/Contents/Info.plist")"

APPEX="$APP/Contents/PlugIns/RcTrollUsage.appex"
mkdir -p "$APPEX/Contents/MacOS" "$APPEX/Contents/Resources" "$APP/Contents/Frameworks"
WORK="$(mktemp -d)"
widgets=()
libraries=()
for arch in "$@"; do
    # An extension has no main function of its own. Without this entry point
    # it traps at launch and never reaches the widget gallery.
    (cd "$SRC" && swiftc -O -parse-as-library -module-name RcTrollUsage \
        -target "$arch-apple-$TARGET_OS" "${WIDGET[@]}" \
        -Xlinker -e -Xlinker _NSExtensionMain -o "$WORK/widget-$arch")
    (cd "$SRC" && swiftc -O -parse-as-library -emit-library -module-name RcTrollWidgets \
        -target "$arch-apple-$TARGET_OS" Reloader.swift -o "$WORK/reload-$arch.dylib")
    widgets+=("$WORK/widget-$arch")
    libraries+=("$WORK/reload-$arch.dylib")
done
lipo -create "${widgets[@]}" -output "$APPEX/Contents/MacOS/RcTrollUsage"
lipo -create "${libraries[@]}" -output "$APP/Contents/Frameworks/libRcTrollWidgets.dylib"
rm "${widgets[@]}" "${libraries[@]}"
rmdir "$WORK"
cp "$LOGOS"/*.svg "$APPEX/Contents/Resources/"
mkdir -p "$APPEX/Contents/Resources/zh-TW.lproj"
cp "$SRC/locales/zh-TW.lproj/Localizable.strings" "$APPEX/Contents/Resources/zh-TW.lproj/"
cat > "$APPEX/Contents/Resources/zh-TW.lproj/InfoPlist.strings" <<'STRINGS'
"CFBundleDisplayName" = "遠端來戳";
STRINGS

cat > "$APPEX/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>RcTrollUsage</string>
    <key>CFBundleIdentifier</key><string>io.github.cjhwong.remotecometroll.usage</string>
    <key>CFBundleName</key><string>RcTrollUsage</string>
    <key>CFBundleDisplayName</key><string>Remote Come Troll</string>
    <key>CFBundlePackageType</key><string>XPC!</string>
    <key>CFBundleVersion</key><string>$BUILD</string>
    <key>CFBundleShortVersionString</key><string>$VERSION</string>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleLocalizations</key><array><string>en</string><string>zh-TW</string></array>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>RCTrollAppGroup</key><string>$GROUP</string>
    <key>NSExtension</key>
    <dict>
        <key>NSExtensionPointIdentifier</key><string>com.apple.widgetkit-extension</string>
    </dict>
</dict>
</plist>
PLIST
