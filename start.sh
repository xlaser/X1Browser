#!/usr/bin/env bash
# X1Browser 统一入口（macOS）：一个菜单覆盖日常操作。
#   ./start.sh              进入菜单
#   ./start.sh <动作>        不进菜单，直接执行一项后退出，退出码透传
#   ./start.sh -h           用法
#
# 菜单里的每一项都只是转发：运行、构建交给 platform/macos 下的脚本，发布交给
# release.sh；只有“清理”是本脚本自己的逻辑。设计见
# docs/superpowers/specs/2026-12-02-start-menu-design.md
#
# 兼容 macOS 自带的 bash 3.2：set -u 下不能展开空数组；变量一律写成 ${var}
# （变量名后紧跟中文时，裸写 $var 会被当成更长的变量名而报 unbound variable）。
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# 从 Dock / 其他程序启动时 ~/.cargo/bin 可能不在 PATH 里；追加在末尾，不抢 PATH 里已有的 cargo
export PATH="${PATH}:${HOME}/.cargo/bin"

usage() {
  cat <<'EOF'
用法: ./start.sh [选项] [动作]

  （无参数）        进入菜单
  动作              不进菜单，直接执行一项后退出，退出码透传：
                      run         运行（自动按需打包，然后打开）
                      run-debug   运行调试版（前台运行，终端里能看到日志）
                      build       release 打包出 X1Browser.app
                      test        lite-core 单元测试
                      release     签名打包发布（Developer ID 签名 + 公证 + zip）
                      clean       清理构建产物
  --dry-run         只显示将要执行什么，不实际执行；菜单里的每一项都生效
  -h, --help        显示本说明
EOF
}

app_version() {
  sed -nE 's/^version *= *"([^"]+)"/\1/p' "${DIR}/Cargo.toml" | head -n 1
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
  2) 运行（调试版）       前台运行，终端里看日志，Ctrl+C 退出
  3) 构建                 release 打包出 X1Browser.app
  4) 测试                 lite-core 单元测试
  5) 签名打包发布         Developer ID 签名 + 公证 + zip
  6) 清理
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
CLEAN_RELPATHS=(target/bundle target/release-macos target)
CLEAN_LABELS=(打包产物 发布暂存 构建缓存)
CLEAN_DESCS=(X1Browser.app zip、公证日志 全部构建缓存，下次构建全量重编)
AVAILABLE=()

# 列出实际存在的候选，序号从 1 起；AVAILABLE 里是对应的 CLEAN_* 下标
list_clean_candidates() {
  local i path size count
  AVAILABLE=()
  count=0
  echo "可以清理的内容（当前占用）："
  for i in 0 1 2; do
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

do_clean() {
  local choice answer rel path
  if [ "${DRY}" -eq 1 ]; then
    echo "▸ dry-run：不删除任何内容"
  fi
  if ! list_clean_candidates; then
    return 0
  fi
  if [ "${DRY}" -eq 1 ]; then
    return 0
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
  # 只删脚本自己算出来的这三个路径之一
  case "${path}" in
    "${DIR}/target/bundle"|"${DIR}/target/release-macos"|"${DIR}/target") ;;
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
    run)       run_or_echo platform/macos/run-macos.sh ;;
    run-debug) run_or_echo platform/macos/run-macos.sh --debug --console ;;
    build)     run_or_echo platform/macos/make-app.sh release ;;
    test)      run_or_echo cargo test -p lite-core -- --test-threads=1 ;;
    release)   run_or_echo platform/macos/release.sh ;;
    clean)     do_clean ;;
    *) echo "没有这项：$1" >&2; return 2 ;;
  esac
}

menu_loop() {
  local choice name rc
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
      5) name=release ;;
      6) name=clean ;;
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
    run|run-debug|build|test|release|clean)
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

if [ "$(uname -s)" != "Darwin" ]; then
  echo "本入口目前只支持 macOS；Linux 请用 platform/linux/run.sh，Windows 请用 start-windows.ps1（或 Git Bash 里的 ./start-windows.sh）" >&2
  exit 1
fi

cd "${DIR}"

if [ -n "${ACTION}" ]; then
  run_action "${ACTION}"
  exit $?
fi
menu_loop
