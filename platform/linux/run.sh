#!/usr/bin/env bash
# x1-browser 启动器（参数已在银河麒麟 V10 SP1 aarch64 上验证）
#   ./run.sh [url ...]          正常启动
#   LITE_LOG=1 ./run.sh         打开 CEF stderr 日志
#   LITE_DEBUG=1 ./run.sh       开 CDP 调试端口 9223（默认关闭）
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"   # 项目根
cd "$DIR/dist"

# GTK 走 Wayland；CEF 用 headless ozone（OSR 离屏渲染，无 X 依赖，
# 其 X 连接在本机 XWayland 上会挂死主循环，main.rs 已作废 DISPLAY 兜底）
export GDK_BACKEND=wayland
export LD_LIBRARY_PATH="$DIR/dist${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

# 参数说明：
#   ozone-platform=headless    OSR 渲染配合（CEF 侧无窗口系统依赖）
#   disable-gpu                无 GPU 驱动（海思），走 SwiftShader 软渲染
#   no-sandbox / no-zygote     无 root 环境（chrome-sandbox 无法 setuid）
#   password-store=basic       关键：绕过 gnome-keyring，无人值守时 keyring
#                              解锁弹窗会挂死整个浏览器（已实测）
ARGS=(--ozone-platform=headless --disable-gpu --no-sandbox --no-zygote --password-store=basic)
[ "${LITE_LOG:-0}" = "1" ] && ARGS+=(--enable-logging=stderr)
[ "${LITE_DEBUG:-0}" = "1" ] && ARGS+=(--remote-debugging-port=9223)

exec ./x1-browser "${ARGS[@]}" "$@"
