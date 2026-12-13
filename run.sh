#!/bin/zsh
# Builds (only if something changed) and opens the subtitle overlay.
cd "$(dirname "$0")" && cargo build --release -p xuan-overlay -q && exec ./target/release/xuan-overlay
