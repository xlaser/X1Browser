#!/usr/bin/env bash
# start-windows.sh 的测试：全部走 --dry-run 或在临时目录里执行，不联网、不编译、
# 不启动浏览器，不碰项目里真实的构建产物。
# 运行：bash tests/start-windows.test.sh（Windows 的 Git Bash）
set -uo pipefail   # 不加 -e：某个用例失败后要继续跑完再汇总

case "$(uname -s)" in
  MINGW*|MSYS*) ;;
  *) echo "skip 本测试针对 Windows 入口 start-windows.sh，只在 Windows 的 Git Bash 里运行"; exit 0 ;;
esac

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
S="${DIR}/start-windows.sh"
# 版本号和 macOS 版读同一处（产品版本号的单一来源）
VERSION="$(sed -nE 's/^version *= *"([^"]+)"/\1/p' "${DIR}/crates/shell-macos/Cargo.toml" | head -n 1)"
PASS=0
FAIL=0

ok()   { PASS=$((PASS + 1)); echo "ok   $1"; }
fail() { FAIL=$((FAIL + 1)); echo "FAIL $1"; [ -z "${2:-}" ] || printf '     %s\n' "$2"; }

# assert_contains <用例名> <输出> <应包含的子串>
assert_contains() {
  case "$2" in
    *"$3"*) ok "$1" ;;
    *) fail "$1" "输出里没有：$3" ;;
  esac
}
# assert_absent <用例名> <输出> <不应出现的子串>
assert_absent() {
  case "$2" in
    *"$3"*) fail "$1" "输出里不该有：$3" ;;
    *) ok "$1" ;;
  esac
}
# assert_line <用例名> <输出> <应恰好出现的一整行>
assert_line() {
  if grep -Fxq -- "$3" <<< "$2"; then ok "$1"; else fail "$1" "没有这一行：$3"; fi
}
# assert_status <用例名> <期望退出码> <实际退出码>
assert_status() {
  if [ "$2" = "$3" ]; then ok "$1"; else fail "$1" "期望退出码 $2，实际 $3"; fi
}

echo "== 直接模式：每一项转发到正确的命令 =="
out="$("${S}" run --dry-run)"
assert_line "run" "${out}" "▸ 将执行： platform/windows/run-windows.sh"
out="$("${S}" run-debug --dry-run)"
assert_line "run-debug" "${out}" "▸ 将执行： platform/windows/run-windows.sh --debug --console"
out="$("${S}" build --dry-run)"
assert_line "build" "${out}" "▸ 将执行： platform/windows/make-dist.sh release"
out="$("${S}" test --dry-run)"
assert_line "test" "${out}" "▸ 将执行： cargo test -p lite-core -p shell-windows --lib -- --test-threads=1"
out="$("${S}" --dry-run build)"
assert_line "--dry-run 放在动作前面也行" "${out}" "▸ 将执行： platform/windows/make-dist.sh release"

echo "== 菜单模式：选数字与直接参数等价 =="
out="$(printf '1\n' | "${S}" --dry-run)"
assert_line "菜单 1 = run" "${out}" "▸ 将执行： platform/windows/run-windows.sh"
out="$(printf '2\n' | "${S}" --dry-run)"
assert_line "菜单 2 = run-debug" "${out}" "▸ 将执行： platform/windows/run-windows.sh --debug --console"
out="$(printf '3\n' | "${S}" --dry-run)"
assert_line "菜单 3 = build" "${out}" "▸ 将执行： platform/windows/make-dist.sh release"
out="$(printf '4\n' | "${S}" --dry-run)"
assert_line "菜单 4 = test" "${out}" "▸ 将执行： cargo test -p lite-core -p shell-windows --lib -- --test-threads=1"
out="$(printf '5\n' | "${S}" --dry-run)"
assert_contains "菜单 5 = clean" "${out}" "▸ dry-run：不删除任何内容"
out="$(printf '0\n' | "${S}")"
assert_contains "标题行有版本号" "${out}" "X1Browser ${VERSION}"
assert_contains "菜单列出退出项" "${out}" "0) 退出"

echo "== 非法输入 =="
out="$(printf '6\nabc\n3\n' | "${S}" --dry-run)"
assert_contains "数字不在菜单内有提示" "${out}" "没有这一项：6"
assert_contains "文字输入有提示" "${out}" "没有这一项：abc"
assert_line "提示后仍可继续选择" "${out}" "▸ 将执行： platform/windows/make-dist.sh release"

echo "== 退出码 =="
"${S}" -h >/dev/null 2>&1; rc=$?
assert_status "-h 退出码 0" 0 "${rc}"
"${S}" bogus >/dev/null 2>&1; rc=$?
assert_status "无法识别的参数退出码 1" 1 "${rc}"
"${S}" build run --dry-run >/dev/null 2>&1; rc=$?
assert_status "指定两个动作退出码 1" 1 "${rc}"

FAKE="$(mktemp -d)"
mkdir -p "${FAKE}/bin"
printf '#!/bin/sh\nexit 3\n' > "${FAKE}/bin/cargo"
chmod +x "${FAKE}/bin/cargo"
PATH="${FAKE}/bin:${PATH}" "${S}" test >/dev/null 2>&1; rc=$?
assert_status "直接模式透传退出码" 3 "${rc}"

out="$(cd / && "${S}" build --dry-run)"
assert_line "从别的工作目录调用也能转发" "${out}" "▸ 将执行： platform/windows/make-dist.sh release"

echo "== 清理：dry-run 只列出不删除 =="
before="$(ls -A "${DIR}/target" 2>/dev/null | sort)"
out="$("${S}" clean --dry-run)"
rc=$?
assert_status "clean --dry-run 退出码 0" 0 "${rc}"
assert_contains "有 dry-run 提示" "${out}" "▸ dry-run：不删除任何内容"
after="$(ls -A "${DIR}/target" 2>/dev/null | sort)"
if [ "${before}" = "${after}" ]; then ok "target/ 内容不变"; else fail "target/ 内容变了" "之前：${before}；之后：${after}"; fi

echo "== 清理：在临时副本里真的删除 =="
# start-windows.sh 以自身位置推算项目根，把它拷进一个带假目录的临时沙箱即可安全地测真实删除
SANDBOX="$(mktemp -d)"
mkdir -p "${SANDBOX}/crates/shell-macos" "${SANDBOX}/platform/windows"
printf '[package]\nname = "shell-macos"\nversion = "9.9.9"\n' > "${SANDBOX}/crates/shell-macos/Cargo.toml"
cp "${S}" "${SANDBOX}/start-windows.sh"

# 清理之前脚本会问 tasklist 有没有浏览器 / 自检程序在运行，有就拒绝清理。这台机器上可能正开着
# 真的浏览器（用户自己开的），这些用例就都走不到：把 tasklist 换成「什么都没在运行」的假的，
# 只有专门测「还在运行时不清理」的那一条自己另报一个
quiet_tasklist() {
  printf '#!/bin/sh\necho "INFO: No tasks are running which match the specified criteria."\n' > "${FAKE}/bin/tasklist"
  chmod +x "${FAKE}/bin/tasklist"
}
quiet_tasklist
SAVED_PATH="${PATH}"
PATH="${FAKE}/bin:${PATH}"

fill_target() {
  rm -rf "${SANDBOX}/target"
  mkdir -p "${SANDBOX}/target/dist/windows/X1Browser" "${SANDBOX}/target/debug"
  echo x > "${SANDBOX}/target/dist/windows/X1Browser/x1-browser-windows.exe"
  echo x > "${SANDBOX}/target/debug/keep.txt"
}

# 每个用例开始前都把沙箱恢复成「打包产物 + 构建缓存都在」：删过一项之后，后面各项的序号会变
fill_target
out="$(printf '1\ny\n' | bash "${SANDBOX}/start-windows.sh" clean)"; rc=$?
assert_status "删除打包产物退出码 0" 0 "${rc}"
assert_contains "列出候选" "${out}" "构建缓存"
if [ ! -d "${SANDBOX}/target/dist/windows" ]; then ok "target/dist/windows 已删除"; else fail "target/dist/windows 还在"; fi
if [ -d "${SANDBOX}/target/debug" ]; then ok "target/debug 保留"; else fail "target/debug 被误删"; fi

# 打包产物删掉之后只剩一项：1 就是构建缓存
out="$(printf '1\ny\n' | bash "${SANDBOX}/start-windows.sh" clean)"; rc=$?
assert_status "删掉打包产物后序号顺延，1 = 构建缓存" 0 "${rc}"
if [ ! -d "${SANDBOX}/target" ]; then ok "target 已删除"; else fail "target 还在"; fi

fill_target
out="$(printf '1\nn\n' | bash "${SANDBOX}/start-windows.sh" clean)"; rc=$?
assert_status "回答 N 退出码 0" 0 "${rc}"
assert_contains "回答 N 有取消提示" "${out}" "已取消"
if [ -d "${SANDBOX}/target/dist/windows" ]; then ok "回答 N 时不删除"; else fail "回答 N 时仍然删了"; fi

fill_target
out="$(bash "${SANDBOX}/start-windows.sh" clean --dry-run)"; rc=$?
assert_status "沙箱里 clean --dry-run 退出码 0" 0 "${rc}"
assert_contains "沙箱里 dry-run 有提示" "${out}" "▸ dry-run：不删除任何内容"
if [ -f "${SANDBOX}/target/dist/windows/X1Browser/x1-browser-windows.exe" ]; then ok "dry-run 不删除"; else fail "dry-run 把文件删了"; fi

fill_target
out="$(printf '9\n' | bash "${SANDBOX}/start-windows.sh" clean)"; rc=$?
assert_status "候选里没有这个序号退出码 1" 1 "${rc}"
assert_contains "序号超出有提示" "${out}" "没有这一项：9"
if [ -d "${SANDBOX}/target/dist/windows" ]; then ok "序号超出时不删除"; else fail "序号超出时仍然删了"; fi

# 浏览器或自检程序还在运行：它们占着构建目录里的文件，这时不清理。
# 用一个假的 tasklist 顶在 PATH 前面，报一个正在运行的 x1-browser-windows.exe
printf '#!/bin/sh\necho "x1-browser-windows.exe                 1234 Console                    1     20,000 K"\n' > "${FAKE}/bin/tasklist"
chmod +x "${FAKE}/bin/tasklist"
fill_target
out="$(printf '1\ny\n' | bash "${SANDBOX}/start-windows.sh" clean)"; rc=$?
assert_status "浏览器还在运行时不清理，退出码 1" 1 "${rc}"
assert_contains "说明原因" "${out}" "还在运行"
assert_contains "列出占着文件的程序" "${out}" "x1-browser-windows.exe"
if [ -d "${SANDBOX}/target/dist/windows" ]; then ok "浏览器还在运行时什么都没删"; else fail "浏览器还在运行时仍然删了"; fi
# 后面的用例回到「什么都没在运行」
quiet_tasklist

fill_target
out="$(printf '2\ny\n' | bash "${SANDBOX}/start-windows.sh" clean)"; rc=$?
assert_status "删除全部构建缓存退出码 0" 0 "${rc}"
assert_contains "删除 target 前有全量重编提示" "${out}" "下次构建会全量重编"
if [ ! -d "${SANDBOX}/target" ]; then ok "target 已删除"; else fail "target 还在"; fi

out="$(bash "${SANDBOX}/start-windows.sh" clean)"; rc=$?
assert_status "没有可清理的内容时退出码 0" 0 "${rc}"
assert_contains "没有可清理的内容时有提示" "${out}" "没有需要清理的内容"
rm -rf "${SANDBOX}"
rm -f "${FAKE}/bin/tasklist"
PATH="${SAVED_PATH}"

echo "== platform/windows 下的脚本：不构建也能验的部分 =="
RUN="${DIR}/platform/windows/run-windows.sh"
DIST="${DIR}/platform/windows/make-dist.sh"
out="$("${RUN}" -h 2>&1)"; rc=$?
assert_status "run-windows.sh -h 退出码 0" 0 "${rc}"
assert_contains "run-windows.sh -h 有用法" "${out}" "用法: platform/windows/run-windows.sh"
"${RUN}" --nope >/dev/null 2>&1; rc=$?
assert_status "run-windows.sh 不认识的参数退出码 1" 1 "${rc}"
"${RUN}" --dry-run a b >/dev/null 2>&1; rc=$?
assert_status "run-windows.sh 指定两个网址退出码 1" 1 "${rc}"
out="$("${DIST}" bogus 2>&1)"; rc=$?
assert_status "make-dist.sh 不认识的构建类型退出码 1" 1 "${rc}"
assert_contains "make-dist.sh 报错带用法" "${out}" "用法"

echo "== 浏览器还开着：占着文件，不重新打包（假的 tasklist 报一个在运行的；假的 cargo 一被调到就喊） =="
printf '#!/bin/sh\necho "x1-browser-windows.exe                 1234 Console                    1     20,000 K"\n' > "${FAKE}/bin/tasklist"
chmod +x "${FAKE}/bin/tasklist"
printf '#!/bin/sh\necho "CARGO WAS CALLED" >&2\nexit 3\n' > "${FAKE}/bin/cargo"
chmod +x "${FAKE}/bin/cargo"
# 沙箱里有一份 release 产物，另有一个比它新的源码文件：本来该重新打包
SB="$(mktemp -d)"
mkdir -p "${SB}/platform/windows" "${SB}/crates" "${SB}/target/dist/windows/X1Browser"
cp "${RUN}" "${SB}/platform/windows/run-windows.sh"
echo release > "${SB}/target/dist/windows/.profile"
echo x > "${SB}/target/dist/windows/X1Browser/x1-browser-windows.exe"
echo x > "${SB}/crates/newer.rs"
touch -d '2020-01-01' "${SB}/target/dist/windows/X1Browser/x1-browser-windows.exe"
out="$(cd / && PATH="${FAKE}/bin:${PATH}" bash "${SB}/platform/windows/run-windows.sh" --dry-run 2>&1)"; rc=$?
assert_status "run-windows.sh：源码有改动但浏览器还开着，--dry-run 退出码 0" 0 "${rc}"
assert_contains "说明现在打包会失败" "${out}" "浏览器还开着"
assert_contains "说明这次用的是改动之前的版本" "${out}" "改动之前的版本"
assert_line "照旧启动现有的产物" "${out}" "▸ 将执行： target/dist/windows/X1Browser/x1-browser-windows.exe"
assert_line "说明这次不打包" "${out}" "▸ 这次不打包，用现有的产物启动"
assert_absent "不谎称产物是最新" "${out}" "产物已是最新"
assert_absent "没有去构建" "${out}" "CARGO WAS CALLED"
out="$(PATH="${FAKE}/bin:${PATH}" bash "${SB}/platform/windows/run-windows.sh" --build-only 2>&1)"; rc=$?
assert_status "run-windows.sh：只打包不启动时退出码 1" 1 "${rc}"
assert_contains "请用户先关掉浏览器" "${out}" "先关掉所有浏览器窗口"
assert_absent "只打包时也没有去构建" "${out}" "CARGO WAS CALLED"
rm -rf "${SB}"
out="$(PATH="${FAKE}/bin:${PATH}" bash "${DIST}" release 2>&1)"; rc=$?
assert_status "make-dist.sh：浏览器还开着时退出码 1" 1 "${rc}"
assert_contains "make-dist.sh 说明原因" "${out}" "浏览器还开着"
assert_absent "make-dist.sh 没有构建" "${out}" "CARGO WAS CALLED"

rm -rf "${FAKE}"
echo
echo "通过 ${PASS}，失败 ${FAIL}"
[ "${FAIL}" -eq 0 ]
