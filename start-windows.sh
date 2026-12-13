#!/usr/bin/env bash
# X1Browser 统一入口（Windows，在 Git Bash 里跑）：一个菜单覆盖日常操作。
#   ./start-windows.sh              进入菜单
#   ./start-windows.sh <动作>        不进菜单，直接执行一项后退出，退出码透传
#   ./start-windows.sh -h           用法
#
# 和 macOS 的 start.sh 是同一套设计（docs/superpowers/specs/2026-12-02-start-menu-design.md）：
# 菜单里的每一项都只是转发——运行交给 platform/windows/run-windows.sh，构建交给
# platform/windows/make-dist.sh；只有“清理”是本脚本自己的逻辑。
# 没有“发布”这一项：Windows 版没有签名流程，构建出来的目录就是分发物。
#
# 版本号和 macOS 版读同一处：产品版本号的单一来源是 crates/shell-macos/Cargo.toml。
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# cargo 装在 ~/.cargo/bin；从资源管理器或其他程序启动时可能不在 PATH 里。
# 追加在末尾，不抢 PATH 里已有的 cargo
export PATH="${PATH}:${HOME}/.cargo/bin"

# 只在 Windows 上用；别的平台提示后退出
case "$(uname -s)" in
  MINGW*|MSYS*) ;;
  *)
    echo "本入口在 Windows 的 Git Bash 里用；macOS 请用 ./start.sh，Linux 请用 platform/linux/run.sh" >&2
    exit 1
    ;;
esac

usage() {
  cat <<'EOF'
用法: ./start-windows.sh [选项] [动作]

  （无参数）        进入菜单
  动作              不进菜单，直接执行一项后退出，退出码透传：
                      run         运行（自动按需打包，然后打开）
                      run-debug   运行调试版（前台运行，日志打到终端）
                      build       release 打包出 target/dist/windows/X1Browser
                      test        lite-core 与 shell-windows 的单元测试
                      clean       清理构建产物
  --dry-run         只显示将要执行什么，不实际执行；菜单里的每一项都生效
  -h, --help        显示本说明
EOF
}

app_version() {
  sed -nE 's/^version *= *"([^"]+)"/\1/p' "${DIR}/crates/shell-macos/Cargo.toml" | head -n 1
}

# 标题行：版本号 + 分支与短提交号（不在 git 仓库里时省略后者）
header() {
  local branch sha
  branch="$(git -C "${DIR}" rev-parse --abbrev-ref HEAD 2>/dev/null || true)"
  sha="$(git -C "${DIR}" rev-parse --short HEAD 2>/dev/null || true)"
  if [ -n "${branch}" ] && [ -n "${sha}" ]; then
    echo "X1Browser $(app_version)（${branch} · ${sha}）"
  else
    echo "X1Browser $(app_version)"
  fi
}

menu() {
  cat <<'EOF'

  1) 运行                 自动按需打包，然后打开
  2) 运行（调试版）       前台运行，日志打到终端；关掉浏览器窗口回到菜单
  3) 构建                 release 打包出 target/dist/windows/X1Browser
  4) 测试                 lite-core 与 shell-windows 的单元测试
  5) 清理
  0) 退出
EOF
}

DRY=0

# 执行一条命令；--dry-run 时只打印。路径都相对项目根。
run_or_echo() {
  if [ "${DRY}" -eq 1 ]; then
    printf '▸ 将执行：'
    printf ' %q' "$@"
    printf '\n'
    return 0
  fi
  "$@"
}

# 把 ASCII 文本补空格到指定宽度（中文标签在调用处另行对齐）
pad() {
  local s="$1" w="$2"
  while [ "${#s}" -lt "${w}" ]; do s="${s} "; done
  printf '%s' "${s}"
}

# 清理候选：路径相对项目根；标签都是 4 个字，方便对齐
CLEAN_RELPATHS=(target/dist/windows target)
CLEAN_LABELS=(打包产物 构建缓存)
CLEAN_DESCS=("X1Browser 免安装目录" "全部构建缓存，下次构建全量重编")
AVAILABLE=()

# 列出实际存在的候选，序号从 1 起；AVAILABLE 里是对应的 CLEAN_* 下标
list_clean_candidates() {
  local i path size count
  AVAILABLE=()
  count=0
  echo "可以清理的内容（当前占用）："
  for i in 0 1; do
    path="${DIR}/${CLEAN_RELPATHS[$i]}"
    [ -d "${path}" ] || continue
    size="$(du -sh "${path}" 2>/dev/null | cut -f1)"
    AVAILABLE+=("$i")
    count=$((count + 1))
    printf '  %d) %s    %s%s   %s\n' "${count}" "${CLEAN_LABELS[$i]}" \
      "$(pad "${CLEAN_RELPATHS[$i]}/" 22)" "$(pad "${size}" 5)" "${CLEAN_DESCS[$i]}"
  done
  if [ "${count}" -eq 0 ]; then
    echo "  （无）"
    echo "没有需要清理的内容。"
    return 1
  fi
  echo "  0) 取消"
}

# 浏览器或自检程序还开着时，它们占着构建目录里的文件（运行中的 exe 删不掉）。
# 按映像名查：输出里有这几个名字就是还在运行
busy_processes() {
  tasklist //NH 2>/dev/null | grep -aiE 'x1-browser-windows\.exe|_selftest\.exe' || true
}

do_clean() {
  local choice answer rel path busy line
  if [ "${DRY}" -eq 1 ]; then
    echo "▸ dry-run：不删除任何内容"
  fi
  busy="$(busy_processes)"
  if ! list_clean_candidates; then
    return 0
  fi
  if [ "${DRY}" -eq 1 ]; then
    return 0
  fi
  # 这会儿删，要么删不掉，要么删掉一半（运行中的 exe 还在，旁边的规则文件没了）
  if [ -n "${busy}" ]; then
    echo "⚠ 这些程序还在运行，占着构建目录里的文件。先关掉它们再清理："
    while IFS= read -r line; do echo "    ${line}"; done <<< "${busy}"
    return 1
  fi
  printf '请选择：'
  if ! read -r choice; then echo; echo "已取消。"; return 0; fi
  choice="$(printf '%s' "${choice}" | tr -d '[:space:]')"
  case "${choice}" in
    0) echo "已取消。"; return 0 ;;
    ''|*[!0-9]*) echo "没有这一项：${choice}"; return 1 ;;
  esac
  if [ "${choice}" -lt 1 ] || [ "${choice}" -gt "${#AVAILABLE[@]}" ]; then
    echo "没有这一项：${choice}"
    return 1
  fi
  rel="${CLEAN_RELPATHS[${AVAILABLE[$((choice - 1))]}]}"
  path="${DIR}/${rel}"
  # 只删脚本自己算出来的这两个路径之一
  case "${path}" in
    "${DIR}/target/dist/windows"|"${DIR}/target") ;;
    *) echo "拒绝删除：${path}" >&2; return 1 ;;
  esac
  echo "将删除：${path}"
  if [ "${rel}" = "target" ]; then
    echo "  注意：下次构建会全量重编。"
  fi
  printf '确认删除？[y/N] '
  if ! read -r answer; then echo; echo "已取消。"; return 0; fi
  case "${answer}" in
    y|Y|yes|YES) ;;
    *) echo "已取消。"; return 0 ;;
  esac
  if ! rm -rf "${path}"; then
    echo "✗ 删除失败：${path}" >&2
    return 1
  fi
  echo "✅ 已删除：${path}"
}

run_action() {
  case "$1" in
    run)       run_or_echo platform/windows/run-windows.sh ;;
    run-debug) run_or_echo platform/windows/run-windows.sh --debug --console ;;
    build)     run_or_echo platform/windows/make-dist.sh release ;;
    test)      run_or_echo cargo test -p lite-core -p shell-windows --lib -- --test-threads=1 ;;
    clean)     do_clean ;;
    *) echo "没有这项：$1" >&2; return 2 ;;
  esac
}

menu_loop() {
  local choice name rc dummy
  header
  while true; do
    menu
    printf '请选择：'
    if ! read -r choice; then echo; exit 0; fi
    choice="$(printf '%s' "${choice}" | tr -d '[:space:]')"
    case "${choice}" in
      0) exit 0 ;;
      1) name=run ;;
      2) name=run-debug ;;
      3) name=build ;;
      4) name=test ;;
      5) name=clean ;;
      *) echo "没有这一项：${choice}"; continue ;;
    esac
    echo
    if run_action "${name}"; then
      if [ "${name}" != "clean" ]; then echo "✅ 完成"; fi
    else
      rc=$?
      if [ "${name}" = "run-debug" ]; then
        echo "▸ 已退出（退出码 ${rc}）"
      else
        echo "✗ 失败（退出码 ${rc}）"
      fi
    fi
    printf '按回车返回菜单…'
    read -r dummy || exit 0
  done
}

ACTION=""
for arg in "$@"; do
  case "${arg}" in
    --dry-run) DRY=1 ;;
    -h|--help) usage; exit 0 ;;
    run|run-debug|build|test|clean)
      if [ -n "${ACTION}" ]; then
        echo "只能指定一个动作：${ACTION} ${arg}" >&2
        exit 1
      fi
      ACTION="${arg}" ;;
    *)
      echo "不认识的参数：${arg}" >&2
      echo >&2
      usage >&2
      exit 1 ;;
  esac
done

cd "${DIR}"

if [ -n "${ACTION}" ]; then
  run_action "${ACTION}"
  exit $?
fi
menu_loop
