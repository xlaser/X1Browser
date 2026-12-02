#!/usr/bin/env bash
# start.sh 的测试：全部走 --dry-run 或在临时目录里执行，不联网、不编译，
# 不碰项目里真实的构建产物。
# 运行：bash tests/start-sh.test.sh
set -uo pipefail   # 不加 -e：某个用例失败后要继续跑完再汇总
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
S="${DIR}/start.sh"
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
assert_line "run" "${out}" "▸ 将执行： platform/macos/run-macos.sh"
out="$("${S}" run-debug --dry-run)"
assert_line "run-debug" "${out}" "▸ 将执行： platform/macos/run-macos.sh --debug --console"
out="$("${S}" build --dry-run)"
assert_line "build" "${out}" "▸ 将执行： platform/macos/make-app.sh release"
out="$("${S}" test --dry-run)"
assert_line "test" "${out}" "▸ 将执行： cargo test -p lite-core -- --test-threads=1"
out="$("${S}" release --dry-run)"
assert_line "release" "${out}" "▸ 将执行： platform/macos/release.sh"
out="$("${S}" --dry-run build)"
assert_line "--dry-run 放在动作前面也行" "${out}" "▸ 将执行： platform/macos/make-app.sh release"

echo "== 菜单模式：选数字与直接参数等价 =="
out="$(printf '1\n' | "${S}" --dry-run)"
assert_line "菜单 1 = run" "${out}" "▸ 将执行： platform/macos/run-macos.sh"
out="$(printf '2\n' | "${S}" --dry-run)"
assert_line "菜单 2 = run-debug" "${out}" "▸ 将执行： platform/macos/run-macos.sh --debug --console"
out="$(printf '3\n' | "${S}" --dry-run)"
assert_line "菜单 3 = build" "${out}" "▸ 将执行： platform/macos/make-app.sh release"
out="$(printf '4\n' | "${S}" --dry-run)"
assert_line "菜单 4 = test" "${out}" "▸ 将执行： cargo test -p lite-core -- --test-threads=1"
out="$(printf '5\n' | "${S}" --dry-run)"
assert_line "菜单 5 = release" "${out}" "▸ 将执行： platform/macos/release.sh"
out="$(printf '0\n' | "${S}")"
assert_contains "标题行有版本号" "${out}" "X1Browser ${VERSION}"
assert_contains "菜单列出退出项" "${out}" "0) 退出"

echo "== 非法输入 =="
out="$(printf '9\nabc\n3\n' | "${S}" --dry-run)"
assert_contains "数字不在菜单内有提示" "${out}" "没有这一项：9"
assert_contains "文字输入有提示" "${out}" "没有这一项：abc"
assert_line "提示后仍可继续选择" "${out}" "▸ 将执行： platform/macos/make-app.sh release"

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
assert_line "从别的工作目录调用也能转发" "${out}" "▸ 将执行： platform/macos/make-app.sh release"

echo "== 清理：dry-run 只列出不删除 =="
before="$(ls -A "${DIR}/target" 2>/dev/null | sort)"
out="$("${S}" clean --dry-run)"
rc=$?
assert_status "clean --dry-run 退出码 0" 0 "${rc}"
assert_contains "有 dry-run 提示" "${out}" "▸ dry-run：不删除任何内容"
after="$(ls -A "${DIR}/target" 2>/dev/null | sort)"
if [ "${before}" = "${after}" ]; then ok "target/ 内容不变"; else fail "target/ 内容变了" "之前：${before}；之后：${after}"; fi

echo "== 清理：在临时副本里真的删除 =="
# start.sh 以自身位置推算项目根，把它拷进一个带假目录的临时沙箱即可安全地测真实删除
SANDBOX="$(mktemp -d)"
mkdir -p "${SANDBOX}/crates/shell-macos" "${SANDBOX}/platform/macos"
mkdir -p "${SANDBOX}/target/bundle" "${SANDBOX}/target/release-macos" "${SANDBOX}/target/debug"
printf '[package]\nname = "shell-macos"\nversion = "9.9.9"\n' > "${SANDBOX}/crates/shell-macos/Cargo.toml"
cp "${S}" "${SANDBOX}/start.sh"

out="$(printf '1\ny\n' | bash "${SANDBOX}/start.sh" clean)"; rc=$?
assert_status "删除打包产物退出码 0" 0 "${rc}"
assert_contains "列出候选" "${out}" "构建缓存"
if [ ! -d "${SANDBOX}/target/bundle" ]; then ok "target/bundle 已删除"; else fail "target/bundle 还在"; fi
if [ -d "${SANDBOX}/target/debug" ]; then ok "target/debug 保留"; else fail "target/debug 被误删"; fi
if [ -d "${SANDBOX}/target/release-macos" ]; then ok "target/release-macos 保留"; else fail "target/release-macos 被误删"; fi

out="$(printf '2\nn\n' | bash "${SANDBOX}/start.sh" clean)"; rc=$?
assert_status "回答 N 退出码 0" 0 "${rc}"
assert_contains "回答 N 有取消提示" "${out}" "已取消"
if [ -d "${SANDBOX}/target/debug" ]; then ok "回答 N 时不删除"; else fail "回答 N 时仍然删了"; fi

out="$(printf '2\ny\n' | bash "${SANDBOX}/start.sh" clean)"; rc=$?
assert_status "删除全部构建缓存退出码 0" 0 "${rc}"
assert_contains "删除 target 前有全量重编提示" "${out}" "下次构建会全量重编"
if [ ! -d "${SANDBOX}/target" ]; then ok "target 已删除"; else fail "target 还在"; fi
rm -rf "${SANDBOX}"

echo "== release.sh --dry-run =="
if security find-identity -v -p codesigning 2>/dev/null | grep -q 'Developer ID Application:'; then
  out="$("${DIR}/platform/macos/release.sh" --dry-run 2>&1)"; rc=$?
  assert_status "release --dry-run 退出码 0" 0 "${rc}"
  assert_contains "用 Developer ID 证书签名" "${out}" "codesign --force --sign Developer"
  assert_contains "开启 hardened runtime" "${out}" "--options runtime"
  assert_contains "zip 文件名带版本号和架构" "${out}" "X1Browser-${VERSION}-macos-arm64.zip"
  assert_contains "公证配置名" "${out}" "--keychain-profile x1browser-notary"
  assert_contains "公证前先压缩" "${out}" "ditto -c -k --keepParent target/release-macos/X1Browser.app"
  assert_contains "公证后装订" "${out}" "xcrun stapler staple target/release-macos/X1Browser.app"
  out="$("${DIR}/platform/macos/release.sh" --no-notarize --dry-run 2>&1)"; rc=$?
  assert_status "--no-notarize --dry-run 退出码 0" 0 "${rc}"
  if grep -q 'notarytool submit' <<< "${out}"; then fail "--no-notarize 不该出现公证命令"; else ok "--no-notarize 不出现公证命令"; fi
  "${DIR}/platform/macos/release.sh" --identity "bogus" --dry-run >/dev/null 2>&1; rc=$?
  assert_status "--identity 指定无效证书退出码 1" 1 "${rc}"
else
  echo "skip 本机没有 Developer ID 证书，跳过 release.sh 的 dry-run 测试"
fi

rm -rf "${FAKE}"
echo
echo "通过 ${PASS}，失败 ${FAIL}"
[ "${FAIL}" -eq 0 ]
