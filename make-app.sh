#!/bin/bash
# Build Recipe Box.app and install it in /Applications.
#   ./make-app.sh            build + install
#   ./make-app.sh --no-install   build only (leaves the app in ./build)
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

echo "Building..."
cargo build --release

APP="build/Recipe Box.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/recipebox "$APP/Contents/MacOS/recipebox"
cp packaging/Info.plist "$APP/Contents/Info.plist"
# The version shown in Finder comes from Cargo.toml, so it never falls behind.
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
plutil -replace CFBundleShortVersionString -string "$VERSION" "$APP/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$VERSION" "$APP/Contents/Info.plist"

# Icon: render all the sizes macOS wants from the 1024px master.
ICONSET="build/AppIcon.iconset"
rm -rf "$ICONSET"; mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  sips -z $s $s packaging/icon-1024.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  sips -z $((s*2)) $((s*2)) packaging/icon-1024.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"

# Sign with a lasting certificate if there is one, so the Keychain's "Always Allow"
# keeps working after a rebuild. (Each ad-hoc signature looks like a new app to
# the Keychain, which then asks again.) To make one, see "Signing" in README.md.
IDENTITY="Recipe Box Developer"
if security find-identity -p codesigning 2>/dev/null | grep -q "\"$IDENTITY\""; then
    codesign --force --deep --sign "$IDENTITY" "$APP" >/dev/null
else
    echo "No \"$IDENTITY\" certificate; signing ad hoc (the Keychain will ask again after each rebuild)."
    codesign --force --deep --sign - "$APP" >/dev/null 2>&1 || true
fi
echo "Built $APP"

if [ "${1:-}" != "--no-install" ]; then
  pkill -x recipebox 2>/dev/null && sleep 1 || true
  rm -rf "/Applications/Recipe Box.app"
  cp -R "$APP" /Applications/
  echo "Installed to /Applications/Recipe Box.app"
fi
