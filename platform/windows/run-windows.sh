#!/usr/bin/env bash
# Windows 一键启动 X1Browser（在 Git Bash 里跑）：源码有改动（或还没打包）就先打包，然后打开。
# 没改动时不重新编译，直接启动。只想打包、不启动，用 make-dist.sh。
#
# 用法见 --help。
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${DIR}"

usage() {
  cat <<'EOF'
用法: platform/windows/run-windows.sh [选项] [网址]

  （无参数）        启动；源码有改动或还没打包时先自动打包。
                    浏览器还开着时打包会失败（它占着 exe），这时不打包，用现有产物启动并提示
  网址              启动并打开它，例如 https://www.baidu.com
  --debug           用 debug 构建启动（默认 release）
  --console         前台运行，日志打到这个终端；关掉浏览器窗口脚本才返回
  --build-only      只打包不启动
  --dry-run         只显示将要执行什么，不实际启动
  -h, --help        显示本说明
EOF
}

PROFILE=release
CONSOLE=0
LAUNCH=1
DRY=0
URL=""
for arg in "$@"; do
  case "${arg}" in
    --debug)      PROFILE=debug ;;
    --release)    PROFILE=release ;;
    --console)    CONSOLE=1 ;;
    --build-only) LAUNCH=0 ;;
    --dry-run)    DRY=1 ;;
    -h|--help)    usage; exit 0 ;;
    -*)           echo "不认识的参数：${arg}" >&2; echo >&2; usage >&2; exit 1 ;;
    *)
      if [ -n "${URL}" ]; then
        echo "只能指定一个网址：${URL} ${arg}" >&2
        exit 1
      fi
      URL="${arg}"
      ;;
  esac
done

BIN="target/dist/windows/X1Browser/x1-browser-windows.exe"
STAMP="target/dist/windows/.profile"

# 是否需要重新打包：没有产物 / 现有产物不是这次的构建类型 / 有源码比产物新。
# 自检的临时状态目录（.mimosa、target）不算源码
if [ ! -f "${BIN}" ]; then
  NEED=1; REASON="还没有打包产物"
elif [ "$(cat "${STAMP}" 2>/dev/null)" != "${PROFILE}" ]; then
  NEED=1; REASON="现有产物不是 ${PROFILE} 构建"
elif [ -n "$(find crates Cargo.toml Cargo.lock assets platform/windows/make-dist.sh platform/macos/resources \
              -type f -not -path '*/.mimosa/*' -not -path '*/target/*' -newer "${BIN}" 2>/dev/null | head -n 1)" ]; then
  NEED=1; REASON="源码有改动"
else
  NEED=0
fi

# 开着的浏览器占着文件，这时打包会失败（make-dist.sh 会拒绝）。有现成的产物就先用它启动，并说明这是旧版本；
# 一点产物都没有就只能请用户先关掉浏览器。NEED=2 是「要打包但打包不了」
RUNNING="$(tasklist //NH 2>/dev/null | grep -aiE 'x1-browser-windows\.exe' || true)"
if [ "${NEED}" -eq 1 ] && [ -n "${RUNNING}" ]; then
  echo "⚠ ${REASON}，要重新打包；可是浏览器还开着，占着打包产物，现在打包会失败。" >&2
  if [ "${LAUNCH}" -eq 0 ] || [ ! -f "${BIN}" ]; then
    echo "  先关掉所有浏览器窗口再运行。" >&2
    exit 1
  fi
  echo "  这次用现有的产物启动（是改动之前的版本）；关掉浏览器窗口再运行一次就会重新打包。" >&2
  NEED=2
fi

if [ "${NEED}" -eq 1 ]; then
  echo "▸ ${REASON}，先打包（${PROFILE}）…"
  platform/windows/make-dist.sh "${PROFILE}"
elif [ "${NEED}" -eq 2 ]; then
  echo "▸ 这次不打包，用现有的产物启动"
else
  echo "▸ 产物已是最新（${PROFILE}），跳过打包"
fi

if [ "${LAUNCH}" -eq 0 ]; then
  echo "✅ 已就绪：target/dist/windows/X1Browser"
  exit 0
fi

# 启动命令：带网址就把网址作为第一个参数交给程序
CMD=("${BIN}")
if [ -n "${URL}" ]; then CMD+=("${URL}"); fi

if [ "${DRY}" -eq 1 ]; then
  printf '▸ 将执行：'
  printf ' %q' "${CMD[@]}"
  printf '\n'
  exit 0
fi

# 页面引擎是系统装的 WebView2 运行时：没有的话页面打不开（Win11 自带，Win10 随 Edge 装）。
# 这里只提醒，不拦着；程序里页面区域也会写明原因。
# 机器级安装记在 HKLM 下，按用户安装记在 HKCU 下
RUNTIME_ID='{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
RUNTIME_KEYS=(
  "HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\${RUNTIME_ID}"
  "HKCU\\SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\${RUNTIME_ID}"
)
RUNTIME=0
for key in "${RUNTIME_KEYS[@]}"; do
  if MSYS_NO_PATHCONV=1 reg query "${key}" /v pv >/dev/null 2>&1; then
    RUNTIME=1
    break
  fi
done
if [ "${RUNTIME}" -eq 0 ]; then
  echo "⚠ 没查到 WebView2 运行时：装了 Edge 就有，或者去微软官网下「WebView2 运行时」" >&2
fi

if [ "${CONSOLE}" -eq 1 ]; then
  echo "▸ 前台运行中，关掉浏览器窗口后回来…"
  exec "${CMD[@]}"
fi
# 后台启动，不等它退出，终端不被占着。release 版不带控制台（双击运行也不会多弹一个黑窗口）；
# debug 版带控制台，双击运行时会同时开一个显示日志的窗口——关掉它浏览器也就退出了
"${CMD[@]}" &
echo "✅ 已启动"
