#!/usr/bin/env bash
# 打包 Windows 版的运行时目录（Win32 原生界面 + 系统 WebView2：程序自己不带引擎）。
# 产物 target/dist/windows/X1Browser/，双击里面的 x1-browser-windows.exe 运行。
# 页面由系统装的 WebView2 运行时渲染（Win11 自带；Win10 随 Edge 一起装），所以这个目录只有
# 一个 exe 和广告过滤规则，几 MB。
#
# 用法: platform/windows/make-dist.sh [release|debug]   默认 release
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${DIR}"
PROFILE="${1:-release}"

case "${PROFILE}" in
  release) BUILD=(cargo build --release -p shell-windows) ;;
  debug)   BUILD=(cargo build -p shell-windows) ;;
  *) echo "用法: $0 [release|debug]"; exit 1 ;;
esac

# 开着的浏览器占着文件：从打包目录启动的占着打包产物，cargo run 起来的占着刚构建出来的 exe。
# 先看一眼，不然构建到一半、或者删旧产物删到一半才失败，留下半个目录
if tasklist //NH 2>/dev/null | grep -qiE 'x1-browser-windows\.exe'; then
  echo "✗ 浏览器还开着，占着要写的文件。先关掉所有浏览器窗口再打包。" >&2
  exit 1
fi
"${BUILD[@]}"
BIN="target/${PROFILE}/x1-browser-windows.exe"
[ -f "${BIN}" ] || { echo "二进制不存在: ${BIN}"; exit 1; }

DIST="target/dist/windows"
rm -rf "${DIST}"
mkdir -p "${DIST}/X1Browser/resources"
cp "${BIN}" "${DIST}/X1Browser/"
# 广告过滤的完整规则随程序分发（首次启动无需联网；GPLv3，LICENSES.md 一起带上）。
# 和 macOS 版带的是同一份文件
if [ -d platform/macos/resources/adblock ]; then
  cp -R platform/macos/resources/adblock "${DIST}/X1Browser/resources/"
fi

# 记下这份产物是哪种构建，run-windows.sh 据此判断要不要重新打包
echo "${PROFILE}" > "${DIST}/.profile"

echo "✅ 打包完成: ${DIST}/X1Browser"
du -sh "${DIST}/X1Browser" | awk '{print "   体积:", $1}'
echo "   运行: ${DIST}/X1Browser/x1-browser-windows.exe"
