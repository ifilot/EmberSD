#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
[[ $(uname -s) == Darwin ]] || { echo "Run on macOS with Xcode Command Line Tools installed." >&2; exit 1; }
export MACOSX_DEPLOYMENT_TARGET=12.0
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
mkdir -p dist
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
app="$stage/EmberSD.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
pkgid=$(cargo pkgid --locked)
version=${pkgid##*[@#]}
cp macos/Info.plist "$app/Contents/"
plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$version" "$app/Contents/Info.plist"
cp assets/EmberSD.icns "$app/Contents/Resources/"
cp LICENSE "$app/Contents/Resources/"
for arch in aarch64 x86_64; do
    cargo build --locked --release --target "$arch-apple-darwin"
done
binary="$app/Contents/MacOS/EmberSD"
lipo -create "$CARGO_TARGET_DIR"/{aarch64,x86_64}-apple-darwin/release/embersd -output "$binary"
lipo "$binary" -verify_arch arm64 x86_64
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign "${APPLE_SIGNING_IDENTITY:--}" --options runtime "$app"
codesign --verify --strict "$app"
ditto -c -k --keepParent "$app" dist/EmberSD-macOS.zip
ln -s /Applications "$stage/Applications"
hdiutil create -ov -format UDZO -volname EmberSD -srcfolder "$stage" dist/EmberSD.dmg
hdiutil verify dist/EmberSD.dmg
