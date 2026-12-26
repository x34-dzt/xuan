#!/bin/zsh
# Start the opt-in microphone translation bridge to the configured Discord channel.
set -e
cd "$(dirname "$0")"
echo "[xuan] Checking Discord bridge build..."
cargo build --release --bin xuan
exec ./target/release/xuan --discord "$@"
