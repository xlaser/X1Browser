#!/usr/bin/env bash
# macOS 开发运行：构建主+helper 二进制 → 组装 .app → 启动
# 用法:
#   ./platform/macos/run-macos.sh [url]        # debug 构建并启动
#   ./platform/macos/run-macos.sh --release    # release 构建并启动
#   ./platform/macos/make-app.sh               # release 打包不启动（分发用）
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$DIR"
exec cargo run -p shell-macos --bin bundle-macos "$@"