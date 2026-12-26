#!/bin/zsh
# Builds (only if something changed) and opens the subtitle overlay.
set -e
cd "$(dirname "$0")"
echo "[xuan] Checking release build. Rebuilding can take a minute or more."
cargo build --release -p xuan-overlay
echo "[xuan] Opening the subtitle overlay..."
exec ./target/release/xuan-overlay
