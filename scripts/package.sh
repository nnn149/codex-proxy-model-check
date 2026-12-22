#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
target="${1:-$(rustc -vV | awk '/^host: / {print $2}')}"
case "$target" in
  x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu|aarch64-apple-darwin) ;;
  *) echo "不支持的插件目标平台：$target" >&2; exit 2 ;;
esac
cargo build --locked --release --target "$target" --manifest-path backend/Cargo.toml
"${PLUGIN_CLI:-cpr-plugin}" package --manifest plugin.json \
  --binary "${CARGO_TARGET_DIR:-backend/target}/$target/release/codex-proxy-model-check" \
  --target "$target" --resource-map web=frontend --output-dir dist
