#!/bin/sh
# Builds Pstats.app in this folder. Usage: ./build.sh && open Pstats.app
set -eu
root=$(cd "$(dirname "$0")" && pwd -P)
base=$(cd "$HOME/claude-ws" && pwd -P)
case "$root/" in "$base"/*) ;; *) echo "Move this folder into ~/claude-ws first." >&2; exit 1 ;; esac
cd "$root"
xcode-select -p >/dev/null 2>&1 || { echo "Apple's command line tools are missing. Install them with: xcode-select --install" >&2; exit 1; }

# Downloads, caches and build output all stay in this folder.
mkdir -p tmp
export TMPDIR="$root/tmp" CARGO_HOME="$root/.cargo" CARGO_TARGET_DIR="$root/target" MACOSX_DEPLOYMENT_TARGET=15.7
if [ -d .rustup ] || ! command -v cargo >/dev/null; then
  export RUSTUP_HOME="$root/.rustup" PATH="$root/.cargo/bin:$PATH"
  [ -x .cargo/bin/cargo ] || {
    curl -fsSL https://sh.rustup.rs -o tmp/rustup.sh
    sh tmp/rustup.sh -y --no-modify-path --profile minimal
  }
fi

cargo test --locked --release
cargo build --locked --release
mkdir -p Pstats.app/Contents/MacOS Pstats.app/Contents/Resources
cp Info.plist Pstats.app/Contents/
cp assets/Pstats.icns Pstats.app/Contents/Resources/
cp target/release/pstats Pstats.app/Contents/MacOS/
codesign --force --sign - Pstats.app
touch Pstats.app # so Finder shows a new icon
echo "Built $root/Pstats.app"
