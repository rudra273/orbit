#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
app="$HOME/Applications/Orbit Live.app"
mkdir -p target
swiftc -target "$(uname -m)-apple-macosx14.0" -O -parse-as-library -module-cache-path target/live-cache mac/live.swift -o target/orbit-live
target/orbit-live test
mkdir -p "$app/Contents/MacOS"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>local.orbit.live</string>
<key>CFBundleExecutable</key><string>Orbit Live</string>
<key>CFBundleName</key><string>Orbit Live</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSUIElement</key><true/>
<key>NSScreenCaptureUsageDescription</key><string>Share the main display during an Orbit Live session.</string>
</dict></plist>
PLIST
install -m 755 target/orbit-live "$app/Contents/MacOS/Orbit Live"
codesign --force --sign - "$app"
codesign --verify "$app"
