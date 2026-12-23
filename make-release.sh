#!/bin/bash
# Publish a new version of Recipe Box on GitHub, for the built-in updater.
#   1. Raise "version" in Cargo.toml (e.g. 0.1.0 → 0.2.0) and commit and push.
#   2. ./make-release.sh "What's new in this version"
# Builds the Mac app and the Windows program and installer, then creates the
# GitHub release v<version> with these files:
#   Recipe-Box-mac.zip, Recipe-Box-windows.exe  what the updater downloads
#   Recipe-Box-Setup-<version>.exe              the installer, for new users
#   checksums.txt                               SHA-256 fingerprints, checked before installing
# Needs: gh (signed in), and everything make-app.sh and make-windows.sh need.
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

REPO=$(sed -n 's/^pub const REPO: &str = "\(.*\)";/\1/p' src/update.rs)
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
TAG="v$VERSION"
NOTES="${1:-}"

if gh release view "$TAG" --repo "$REPO" >/dev/null 2>&1; then
    echo "$TAG is already released. Raise the version in Cargo.toml first." >&2
    exit 1
fi

./make-app.sh --no-install
./make-windows.sh

OUT=build/release
rm -rf "$OUT"; mkdir -p "$OUT"
ditto -c -k --keepParent "build/Recipe Box.app" "$OUT/Recipe-Box-mac.zip"
cp "build/windows/Recipe Box.exe" "$OUT/Recipe-Box-windows.exe"
cp "build/windows/Recipe Box Setup $VERSION.exe" "$OUT/Recipe-Box-Setup-$VERSION.exe"
(cd "$OUT" && shasum -a 256 Recipe-Box-mac.zip Recipe-Box-windows.exe "Recipe-Box-Setup-$VERSION.exe" > checksums.txt)

# Goes above the notes, since the list of files doesn't explain itself.
WHICH="**Which file do I need?**
- **Windows:** \`Recipe-Box-Setup-$VERSION.exe\`, the installer.
- **Mac** (Apple chips): \`Recipe-Box-mac.zip\`. Unzip it and drag Recipe Box into Applications.

You can ignore the others. \`Recipe-Box-windows.exe\` is the program without its installer, and \`checksums.txt\` is for checking downloads. Recipe Box uses them to update itself."

gh release create "$TAG" --repo "$REPO" --title "Recipe Box $VERSION" --notes "$WHICH

${NOTES:-Recipe Box $VERSION}" \
    "$OUT/Recipe-Box-mac.zip" "$OUT/Recipe-Box-windows.exe" "$OUT/Recipe-Box-Setup-$VERSION.exe" "$OUT/checksums.txt"
echo "Released $TAG. Copies of Recipe Box will offer it the next time they start."
