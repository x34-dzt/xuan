#!/bin/zsh
# Build and package the host macOS architecture as a locally signed app.
set -euo pipefail
cd "$(dirname "$0")"

cargo build --release -p xuan-overlay "$@"
mkdir -p dist
stage="$(mktemp -d "$PWD/dist/.macos-package.XXXXXX")"
trap 'rm -rf "$stage"' EXIT

package="$stage/Xuan-macOS"
app="$package/Xuan.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/xuan-overlay "$app/Contents/MacOS/xuan-overlay"
cp overlay/icons/icon.icns "$app/Contents/Resources/icon.icns"
cp overlay/Info.plist "$app/Contents/Info.plist"

plist="$app/Contents/Info.plist"
version="$(plutil -extract version raw overlay/tauri.conf.json)"
plutil -insert CFBundleExecutable -string xuan-overlay "$plist"
plutil -insert CFBundleName -string Xuan "$plist"
plutil -insert CFBundlePackageType -string APPL "$plist"
plutil -insert CFBundleShortVersionString -string "$version" "$plist"
plutil -insert CFBundleVersion -string "$version" "$plist"
plutil -insert CFBundleIconFile -string icon.icns "$plist"
plutil -insert LSMinimumSystemVersion -string 14.6 "$plist"

codesign --force --sign - --identifier dev.xuan.overlay "$app"
codesign --verify --strict "$app"
cp .env.example "$package/.env.example"
cat > "$package/README.txt" <<'README'
Xuan — macOS diagnostic build

1. Extract this ZIP and open Xuan.app.
2. If macOS asks for system audio recording permission, allow it.
   Check System Settings > Privacy & Security > Screen & System Audio Recording
   if the prompt is missing.
3. Press Record and play speech through the default output device.
4. Diagnostic log: ~/Library/Logs/Xuan/xuan.log
   Review the lines starting with [xuan] STT to check PCM audio and transcription.
5. Quit using the overlay's Settings menu.

The build uses the existing local development configuration if available.
For another Mac, copy .env.example to .env beside Xuan.app and set your own API
keys and language direction. No private credentials are included in this archive.

This build is ad-hoc signed for local testing.
README

ditto -c -k --keepParent "$package" "$stage/xuan-macos.zip"
mv -f "$stage/xuan-macos.zip" dist/xuan-macos.zip
ls -lh dist/xuan-macos.zip
