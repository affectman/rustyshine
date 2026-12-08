#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
export MACOSX_DEPLOYMENT_TARGET=13.0
out=${CARGO_TARGET_DIR:-$root/target}
if [[ $# -gt 1 ]]; then
    echo "usage: $0 [prebuilt-arm64-binary]" >&2
    exit 2
fi
if [[ $# -eq 1 ]]; then
    binary=$1
else
    cargo build --locked --release --target aarch64-apple-darwin
    binary="$out/aarch64-apple-darwin/release/rustyshine"
fi
[[ -f "$binary" ]] || { echo "Missing Apple Silicon host: $binary" >&2; exit 1; }
dest="$out/package"
mkdir -p "$dest"
stage=$(mktemp -d "$dest/mac-stage.XXXXXXXX")
trap 'rm -r -- "$stage"' EXIT
app="$stage/Rustyshine.app"
# The bundle carries the package version from Cargo.toml.
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
[[ -n "$version" ]] || { echo "Cannot read the version from Cargo.toml" >&2; exit 1; }
mkdir -p "$app/Contents/MacOS"
cp "$binary" "$app/Contents/MacOS/rustyshine"
chmod 755 "$app/Contents/MacOS/rustyshine"
mkdir -p "$app/Contents/Resources"
cp README.md LICENSE "$app/Contents/Resources/"
mkdir -p "$app/Contents/Resources/docs/images"
cp docs/images/panel-home.png "$app/Contents/Resources/docs/images/"
cp docs/THIRD-PARTY.md "$app/Contents/Resources/docs/"
"${PYTHON:-python3}" scripts/package-notices.py aarch64-apple-darwin "$app/Contents/Resources/licenses"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>com.rustyshine.host</string>
  <key>CFBundleName</key><string>Rustyshine</string>
  <key>CFBundleExecutable</key><string>rustyshine</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSScreenCaptureUsageDescription</key><string>Rustyshine streams the selected display to Moonlight.</string>
  <key>NSAudioCaptureUsageDescription</key><string>Rustyshine streams system audio to Moonlight.</string>
  <key>NSLocalNetworkUsageDescription</key><string>Rustyshine accepts Moonlight connections on your local network.</string>
  <key>NSBonjourServices</key><array><string>_nvstream._tcp</string></array>
</dict></plist>
PLIST
zipfile="$stage/Rustyshine-macos-arm64.zip"
if [[ "$(uname -s)" == Darwin ]]; then
    lipo "$app/Contents/MacOS/rustyshine" -verify_arch arm64
    plutil -lint "$app/Contents/Info.plist"
    codesign --force --sign - "$app"
    codesign --verify --strict "$app"
    ditto -c -k --keepParent "$app" "$zipfile"
else
    # For a cross-built archive rcodesign seals the same Info.plist and resource envelope.
    rcodesign sign "$app"
    "${PYTHON:-python3}" src/platform/macos/package_cross.py "$app" "$zipfile"
fi
mv -f -- "$zipfile" "$dest/Rustyshine-macos-arm64.zip"
printf '%s\n' "$dest/Rustyshine-macos-arm64.zip"
