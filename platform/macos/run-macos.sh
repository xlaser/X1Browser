#!/usr/bin/env bash
# macOS 一键启动 X1Browser：源码有改动（或还没打包）就先打包，然后打开。
# 没改动时不重新编译，直接启动。只想打包、不启动，用 make-app.sh。
#
# 兼容 macOS 自带的 bash 3.2：set -u 下不能展开空数组；变量一律写成 ${var}
# （变量名后紧跟中文时，裸写 $var 会被当成更长的变量名而报 unbound variable）。
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${DIR}"

usage() {
  cat <<'EOF'
用法: platform/macos/run-macos.sh [选项] [网址]

  （无参数）        启动；源码有改动或还没打包时先自动打包
  网址              启动并打开它，例如 https://www.baidu.com
  --debug           用 debug 构建启动（默认 release）
  --new             已经在运行时也另开一个新实例（默认只是切到已打开的窗口）
  --console         前台运行，终端里能看到日志，Ctrl+C 退出
  --build-only      只打包不启动
  --dry-run         只显示将要执行什么，不实际启动
  -h, --help        显示本说明
EOF
}

PROFILE=release
NEW=0
CONSOLE=0
LAUNCH=1
DRY=0
URL=""
for arg in "$@"; do
  case "${arg}" in
    --debug)      PROFILE=debug ;;
    --release)    PROFILE=release ;;
    --new)        NEW=1 ;;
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

APP="target/bundle/X1Browser.app"
BIN="${APP}/Contents/MacOS/x1-browser-macos"
STAMP="target/bundle/.profile"

# 是否需要重新打包：没有产物 / 现有产物不是这次的构建类型 / 有源码比产物新
if [ ! -x "${BIN}" ]; then
  NEED=1; REASON="还没有打包产物"
elif [ "$(cat "${STAMP}" 2>/dev/null)" != "${PROFILE}" ]; then
  NEED=1; REASON="现有产物不是 ${PROFILE} 构建"
elif [ -n "$(find crates Cargo.toml Cargo.lock platform/macos/make-app.sh platform/macos/resources \
              -type f -newer "${BIN}" 2>/dev/null | head -n 1)" ]; then
  NEED=1; REASON="源码有改动"
else
  NEED=0
fi

if [ "${NEED}" -eq 1 ]; then
  echo "▸ ${REASON}，先打包（${PROFILE}）…"
  platform/macos/make-app.sh "${PROFILE}"
else
  echo "▸ 产物已是最新（${PROFILE}），跳过打包"
fi

if [ "${LAUNCH}" -eq 0 ]; then
  echo "✅ 已就绪：${APP}"
  exit 0
fi

# 已在运行时，open 只会把那个窗口切到前台：既换不成刚打包的新版本，也不会打开指定的网址
if [ "${CONSOLE}" -eq 0 ] && [ "${NEW}" -eq 0 ]; then
  running="$(pgrep -f 'X1Browser.app/Contents/MacOS/x1-browser-macos' | tr '\n' ' ' || true)"
  if [ -n "${running}" ]; then
    echo "⚠ X1Browser 已在运行（PID ${running}）——这次只会切到那个窗口。"
    if [ "${NEED}" -eq 1 ]; then
      echo "  刚打包的新版本，要完全退出后再启动才会用上。"
    fi
    if [ -n "${URL}" ]; then
      echo "  指定的网址不会在已运行的窗口里打开。"
    fi
    echo "  想另开一个：加 --new。"
  fi
fi

# 启动命令：前台运行直接执行二进制；否则经 open 启动（网址用 --args 透传给程序）
CMD=()
if [ "${CONSOLE}" -eq 1 ]; then
  CMD=("${BIN}")
  if [ -n "${URL}" ]; then CMD+=("${URL}"); fi
else
  CMD=(open)
  if [ "${NEW}" -eq 1 ]; then CMD+=(-n); fi
  CMD+=("${APP}")
  if [ -n "${URL}" ]; then CMD+=(--args "${URL}"); fi
fi

if [ "${DRY}" -eq 1 ]; then
  printf '▸ 将执行：'
  printf ' %q' "${CMD[@]}"
  printf '\n'
  exit 0
fi
if [ "${CONSOLE}" -eq 1 ]; then
  echo "▸ 前台运行中，Ctrl+C 退出…"
  exec "${CMD[@]}"
fi
"${CMD[@]}"
