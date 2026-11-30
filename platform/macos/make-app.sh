#!/usr/bin/env bash
# macOS release 打包：构建优化二进制并组装 .app（不启动）
# 产物: target/bundle/x1-browser-macos.app
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$DIR"
cargo run -p shell-macos --bin bundle-macos -- --release --no-run
echo "产物: target/bundle/x1-browser-macos.app（双击运行）"