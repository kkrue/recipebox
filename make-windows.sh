#!/bin/bash
# Build Recipe Box for 64-bit Windows on this Mac, plus an installer.
# Needs (once):  rustup target add x86_64-pc-windows-gnu
#                brew install mingw-w64 makensis
# Makes, in build/windows/:
#   Recipe Box.exe                   the program on its own (runs from anywhere)
#   Recipe Box Setup <version>.exe   installer: Start menu + desktop shortcuts, uninstaller
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

TARGET=x86_64-pc-windows-gnu
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

echo "Building Recipe Box $VERSION for Windows..."
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
export CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++
export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
export WINDRES=x86_64-w64-mingw32-windres
# One self-contained .exe: no MinGW DLLs to ship alongside it.
export RUSTFLAGS="-C target-feature=+crt-static -C strip=symbols"
cargo build --release --target "$TARGET"

mkdir -p build/windows
cp "target/$TARGET/release/recipebox.exe" "build/windows/Recipe Box.exe"

echo "Making the installer..."
# (makensis crashes when no language is set.)
(cd packaging && LC_ALL=en_US.UTF-8 makensis -V2 -DVERSION="$VERSION" windows-installer.nsi)

ls -lh build/windows
