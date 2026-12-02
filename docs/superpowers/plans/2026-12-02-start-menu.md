# start.sh 统一入口 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在项目根目录提供 `./start.sh` 菜单入口，覆盖运行、构建、测试、签名公证发布、清理，用户只需记住这一个命令。

**Architecture:** `start.sh` 只做菜单与参数分发，运行/构建转发给现有脚本，发布交给新脚本 `platform/macos/release.sh`，清理是 `start.sh` 自己的一小段逻辑。`release.sh` 在暂存目录 `target/release-macos/` 里完成 Developer ID 签名、Apple 公证、装订、校验、冒烟启动和打 zip。所有脚本用 `--dry-run` 暴露“将执行什么”，测试据此断言。

**Tech Stack:** bash 3.2（macOS 自带）、codesign、xcrun notarytool、xcrun stapler、spctl、ditto、cargo。

设计文档：`docs/superpowers/specs/2026-12-02-start-menu-design.md`

## Global Constraints

- 只支持 macOS；非 macOS 上 `start.sh` 打印提示后以退出码 1 退出。
- 兼容 macOS 自带的 bash 3.2.57：不使用 `mapfile`、`${var,,}`、关联数组；`set -u` 下不展开空数组。
- 风格与现有脚本一致：`#!/usr/bin/env bash`、`set -euo pipefail`、变量写成 `${var}`、提示符用 `▸` `✅` `⚠` `✗`、注释与输出用中文。
- 不引入新工具或依赖；`shellcheck` 本机没有，相关步骤在未安装时跳过。
- 新建的两个脚本和测试脚本执行 `chmod +x`（现有脚本在 git 里都是 100755）。
- 清理只会删除项目 `target/` 下的三个固定路径：`target/bundle`、`target/release-macos`、`target`。
- `release.sh` 的任何输出、日志、dry-run 结果里都不得出现密码或密钥内容；脚本不接收应用专用密码，交给 notarytool 自己提示输入。
- 公证配置名固定为 `x1browser-notary`；notarytool 凭据在钥匙串里的服务名按 `com.apple.gke.notary.tool` 查询（本机尚无此类条目，实现时带一层兜底，见 Task 5）。
- 版本号唯一来源：`sed -nE 's/^version *= *"([^"]+)"/\1/p' crates/shell-macos/Cargo.toml | head -n 1`，当前值 `0.2.0`。
- **提交规则：用户尚未授权提交。** 每个任务末尾的“提交”步骤默认跳过，改动留在工作区；只有用户明确说可以提交时才执行 `git add` / `git commit`。
- 所有脚本文件必须用 Write/Edit 工具创建或修改（本机的安全钩子会拦截用 Bash 直接写源码）。
- 本机网络有间歇性的 TLS 中间人：若 `cargo` 下载依赖时报 `SSL certificate problem: self signed certificate`，等一两分钟重试，绝不要关闭证书校验。本计划的构建步骤所需依赖已在本地缓存，正常不需要联网。

---

### Task 1: start.sh 骨架——参数、菜单、五项转发

**Files:**
- Create: `start.sh`
- Create: `tests/start-sh.test.sh`
- Test: `bash tests/start-sh.test.sh`

**Interfaces:**
- Consumes: 现有脚本 `platform/macos/run-macos.sh`、`platform/macos/make-app.sh`，`cargo`（在 PATH 里）。
- Produces: `./start.sh [动作] [--dry-run]`，动作取值 `run | run-debug | build | test | release | clean`。dry-run 时每个转发动作输出一整行 `▸ 将执行： <命令>`。本任务里 `clean` 先输出“清理功能在下一个任务实现”并返回 1。

- [ ] **Step 1: 写失败的测试**

创建 `tests/start-sh.test.sh`：

```bash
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

rm -rf "${FAKE}"
echo
echo "通过 ${PASS}，失败 ${FAIL}"
[ "${FAIL}" -eq 0 ]
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `bash tests/start-sh.test.sh`
Expected: 每个用例都是 `FAIL`（`start.sh` 不存在，退出码 127）。

- [ ] **Step 3: 实现 start.sh**

创建 `start.sh`（`clean` 分支是临时的，Task 2 会替换）：

```bash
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

run_action() {
  case "$1" in
    run)       run_or_echo platform/macos/run-macos.sh ;;
    run-debug) run_or_echo platform/macos/run-macos.sh --debug --console ;;
    build)     run_or_echo platform/macos/make-app.sh release ;;
    test)      run_or_echo cargo test -p lite-core -- --test-threads=1 ;;
    release)   run_or_echo platform/macos/release.sh ;;
    clean)     echo "清理功能在下一个任务实现" >&2; return 1 ;;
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
      echo "✅ 完成"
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
  echo "本入口目前只支持 macOS；Linux 请用 platform/linux/run.sh" >&2
  exit 1
fi

cd "${DIR}"

if [ -n "${ACTION}" ]; then
  run_action "${ACTION}"
  exit $?
fi
menu_loop
```

然后赋予执行权限：

```bash
chmod +x start.sh tests/start-sh.test.sh
```

- [ ] **Step 4: 运行测试，确认通过**

Run: `bash tests/start-sh.test.sh`
Expected: 每个用例都是 `ok`。

- [ ] **Step 5: 人工看一眼菜单**

Run: `printf '0\n' | ./start.sh`
Expected: 打印标题行 `X1Browser 0.2.0（main · e5bab9a）` 和菜单，选 0 后退出。再直接运行 `./start.sh`，确认能交互，选 0 退出。

- [ ] **Step 6: 提交（默认跳过）**

仅当用户已明确同意提交时执行：

```bash
git add start.sh tests/start-sh.test.sh
git commit -m "脚本：新增统一入口 start.sh（菜单 + 转发运行/构建/测试/发布）"
```

---

### Task 2: start.sh 的清理功能

**Files:**
- Modify: `start.sh`（替换 `run_action` 里的 `clean` 分支，新增清理相关的函数和数组）
- Modify: `tests/start-sh.test.sh`（在 `rm -rf "${FAKE}"` 之前插入两组用例）
- Test: `bash tests/start-sh.test.sh`

**Interfaces:**
- Consumes: Task 1 的 `run_action`、`DRY`。
- Produces: `do_clean` 函数；全局数组 `CLEAN_RELPATHS`、`CLEAN_LABELS`、`CLEAN_DESCS`、`AVAILABLE`。dry-run 时输出一行 `▸ dry-run：不删除任何内容`。

- [ ] **Step 1: 写失败的测试**

在 `tests/start-sh.test.sh` 里 `rm -rf "${FAKE}"` 那一行之前插入：

```bash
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
```

- [ ] **Step 2: 运行测试，确认新用例失败**

Run: `bash tests/start-sh.test.sh`
Expected: 新增的清理用例里，`clean --dry-run` 的退出码和提示、`列出候选`、各处“已删除”判断都是 `FAIL`（`clean` 还是占位分支，什么都没做）；有新用例因为“什么都没发生”而恰好通过（`target/ 内容不变`、`target/debug 保留`、`target/release-macos 保留`、`回答 N 时不删除`）。Task 1 的用例仍全部 `ok`。

- [ ] **Step 3: 实现清理功能**

在 `start.sh` 里，把 `run_or_echo` 函数之后、`run_action` 之前插入：

```bash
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
```

把 `run_action` 里的这一行：

```bash
    clean)     echo "清理功能在下一个任务实现" >&2; return 1 ;;
```

替换为：

```bash
    clean)     do_clean ;;
```

在 `menu_loop` 里，把 `if run_action "${name}"; then` 后面的 `echo "✅ 完成"` 改成只对非清理动作打印：

```bash
    if run_action "${name}"; then
      if [ "${name}" != "clean" ]; then echo "✅ 完成"; fi
    else
```

- [ ] **Step 4: 运行测试，确认通过**

Run: `bash tests/start-sh.test.sh`
Expected: 全部 `ok`。

- [ ] **Step 5: 人工看一眼清理列表**

Run: `./start.sh clean --dry-run`
Expected: 列出当前存在的候选（至少有 `构建缓存` 一行，指向 `target/`），最后是 `▸ dry-run：不删除任何内容`。不询问、不删除。

- [ ] **Step 6: 提交（默认跳过）**

仅当用户已明确同意提交时执行：

```bash
git add start.sh tests/start-sh.test.sh
git commit -m "脚本：start.sh 增加清理（打包产物 / 发布暂存 / 全部构建缓存）"
```

---

### Task 3: make-app.sh 的版本号改读 Cargo.toml

**Files:**
- Modify: `platform/macos/make-app.sh:4-12`（读取版本号）、`platform/macos/make-app.sh:24-45`（heredoc 改为展开变量）

**Interfaces:**
- Consumes: 无。
- Produces: `target/bundle/X1Browser.app/Contents/Info.plist` 里的 `CFBundleVersion` 与 `CFBundleShortVersionString` 等于 `crates/shell-macos/Cargo.toml` 的版本。Task 4 的 `release.sh` 用同一条 `sed` 读版本号。

- [ ] **Step 1: 确认当前行为（这一步就是失败测试）**

Run: `platform/macos/make-app.sh release >/dev/null && /usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' target/bundle/X1Browser.app/Contents/Info.plist`
Expected: 输出 `0.2.0`。此时它恰好和 Cargo.toml 一致，所以再用一条命令证明它确实是写死的：

```bash
sed -nE 's/^version *= *"([^"]+)"/\1/p' crates/shell-macos/Cargo.toml | head -n 1
grep -c '0\.2\.0' platform/macos/make-app.sh
```

Expected: 第一条输出 `0.2.0`，第二条输出 `2`（`make-app.sh` 里有两处写死的 `0.2.0`）。

- [ ] **Step 2: 改 make-app.sh**

把开头这几行：

```bash
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$DIR"
PROFILE="${1:-release}"
```

改为：

```bash
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$DIR"
PROFILE="${1:-release}"

# 版本号只写在一处：crates/shell-macos/Cargo.toml（release.sh 打 zip 时也读它）
VERSION="$(sed -nE 's/^version *= *"([^"]+)"/\1/p' crates/shell-macos/Cargo.toml | head -n 1)"
[ -n "${VERSION}" ] || { echo "读不到版本号: crates/shell-macos/Cargo.toml"; exit 1; }
```

把 `cat > "$APP/Contents/Info.plist" <<'EOF'` 这一行里的 `<<'EOF'` 改成 `<<EOF`（去掉引号，让 heredoc 展开变量），并把 plist 里的两行：

```
  <key>CFBundleVersion</key><string>0.2.0</string>
  <key>CFBundleShortVersionString</key><string>0.2.0</string>
```

改为：

```
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
```

这个 heredoc 里没有其他 `$` 或反引号，去掉引号不会带来别的展开。

- [ ] **Step 3: 验证**

Run:

```bash
bash -n platform/macos/make-app.sh && platform/macos/make-app.sh release >/dev/null
v="$(sed -nE 's/^version *= *"([^"]+)"/\1/p' crates/shell-macos/Cargo.toml | head -n 1)"
p="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' target/bundle/X1Browser.app/Contents/Info.plist)"
echo "Cargo.toml=${v} Info.plist=${p}"; [ "${v}" = "${p}" ] && echo MATCH || echo MISMATCH
```

Expected: `Cargo.toml=0.2.0 Info.plist=0.2.0` 和 `MATCH`。`platform/macos/run-macos.sh` 仍能正常判断产物（`platform/macos/run-macos.sh --build-only` 输出 `✅ 已就绪`）。

- [ ] **Step 4: 提交（默认跳过）**

仅当用户已明确同意提交时执行：

```bash
git add platform/macos/make-app.sh
git commit -m "脚本：make-app.sh 的版本号改读 crates/shell-macos/Cargo.toml"
```

---

### Task 4: release.sh 骨架——前置检查、签名、校验、冒烟启动、zip

**Files:**
- Create: `platform/macos/release.sh`
- Modify: `tests/start-sh.test.sh`（在 `rm -rf "${FAKE}"` 之前追加 release 的 dry-run 用例）
- Test: `bash tests/start-sh.test.sh`

**Interfaces:**
- Consumes: Task 3 的 `make-app.sh`（产出 `target/bundle/X1Browser.app`）和同一条读版本号的 `sed`；Task 1 的 `start.sh`（已能把 `release` 转发过来）。
- Produces: `platform/macos/release.sh [--skip-build] [--identity 名称] [--no-notarize] [--dry-run]`。dry-run 时每条命令输出一行 `   将执行： <命令>`（用 `printf %q` 转义参数）。全局变量：`DRY`、`NOTARIZE`、`IDENTITY`、`NOTARY_PROFILE`（值 `x1browser-notary`）、`STAGE`（`target/release-macos`）、`APP`、`ZIP`；函数 `run`、`step`、`die`、`find_identity`、`verify_spctl`、`smoke_test`、`summarize`。Task 5 会在 `main` 里接入 `ensure_notary_profile` 和 `submit_notarization`。

- [ ] **Step 1: 写失败的测试**

在 `tests/start-sh.test.sh` 里 `rm -rf "${FAKE}"` 之前追加（放在 Task 2 插入的内容之后）：

```bash
echo "== release.sh --dry-run =="
if security find-identity -v -p codesigning 2>/dev/null | grep -q 'Developer ID Application:'; then
  out="$("${DIR}/platform/macos/release.sh" --dry-run 2>&1)"; rc=$?
  assert_status "release --dry-run 退出码 0" 0 "${rc}"
  assert_contains "用 Developer ID 证书签名" "${out}" "codesign --force --sign Developer"
  assert_contains "开启 hardened runtime" "${out}" "--options runtime"
  assert_contains "zip 文件名带版本号和架构" "${out}" "X1Browser-${VERSION}-macos-arm64.zip"
  assert_contains "公证配置名" "${out}" "--keychain-profile x1browser-notary"
  out="$("${DIR}/platform/macos/release.sh" --no-notarize --dry-run 2>&1)"; rc=$?
  assert_status "--no-notarize --dry-run 退出码 0" 0 "${rc}"
  if grep -q 'notarytool submit' <<< "${out}"; then fail "--no-notarize 不该出现公证命令"; else ok "--no-notarize 不出现公证命令"; fi
  "${DIR}/platform/macos/release.sh" --identity "bogus" --dry-run >/dev/null 2>&1; rc=$?
  assert_status "--identity 指定无效证书退出码 1" 1 "${rc}"
else
  echo "skip 本机没有 Developer ID 证书，跳过 release.sh 的 dry-run 测试"
fi
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `bash tests/start-sh.test.sh`
Expected: 新增的 release 用例是 `FAIL`（`release.sh` 不存在，退出码 127）；只有 `--no-notarize 不出现公证命令` 因输出为空而碰巧通过。

- [ ] **Step 3: 实现 release.sh 的骨架**

创建 `platform/macos/release.sh`（公证相关的两个函数 `ensure_notary_profile`、`submit_notarization` 留到 Task 5，本任务里对应位置只有 dry-run 打印）：

```bash
#!/usr/bin/env bash
# 签名打包发布（macOS）：构建 → Developer ID 签名 → Apple 公证 → 装订 → 本地校验
# → 冒烟启动 → zip。产物：target/release-macos/X1Browser-<版本>-macos-arm64.zip
#
# 发布在暂存目录 target/release-macos/ 里进行，不动日常运行的 target/bundle/X1Browser.app。
# 公证凭据存在登录钥匙串（配置名见 NOTARY_PROFILE），本脚本不保存也不打印密码。
# 设计见 docs/superpowers/specs/2026-12-02-start-menu-design.md
#
# 兼容 macOS 自带的 bash 3.2：变量一律写成 ${var}。
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${DIR}"
export PATH="${PATH}:${HOME}/.cargo/bin"

NOTARY_PROFILE="x1browser-notary"
STAGE="target/release-macos"
APP="${STAGE}/X1Browser.app"
BUNDLE="target/bundle/X1Browser.app"

SKIP_BUILD=0
NOTARIZE=1
DRY=0
IDENTITY=""
TEAM_ID=""
VERSION=""
ZIP=""

usage() {
  cat <<'EOF'
用法: platform/macos/release.sh [选项]

  （无参数）        构建打包 → Developer ID 签名 → 公证 → 装订 → 校验 → 冒烟启动 → zip
  --skip-build      不重新构建，复用已有的 target/bundle/X1Browser.app
  --identity 名称   指定签名证书（如 "Developer ID Application: Name (TEAMID)"），跳过自动查找
  --no-notarize     签名、校验、冒烟启动、打 zip，跳过公证与装订（不上传）
  --dry-run         只显示将要执行什么，不构建、不签名、不联网
  -h, --help        显示本说明
EOF
}

die() { echo "✗ $1" >&2; exit 1; }

# 失败时指出是哪一步
STEP=""
on_exit() {
  rc=$?
  if [ "${rc}" -ne 0 ] && [ -n "${STEP}" ]; then
    echo "✗ 在「${STEP}」一步失败（退出码 ${rc}）" >&2
  fi
}
trap on_exit EXIT

step() { STEP="$1"; echo; echo "▸ $1"; }

# 执行一条命令；--dry-run 时只打印
run() {
  if [ "${DRY}" -eq 1 ]; then
    printf '   将执行：'
    printf ' %q' "$@"
    printf '\n'
    return 0
  fi
  "$@"
}

app_version() {
  sed -nE 's/^version *= *"([^"]+)"/\1/p' crates/shell-macos/Cargo.toml | head -n 1
}

# 钥匙串里所有有效的代码签名证书名，每行一个（不带引号）
valid_identities() {
  security find-identity -v -p codesigning 2>/dev/null | sed -nE 's/^ *[0-9]+\) [0-9A-F]+ "(.*)"$/\1/p'
}

# 证书名末尾括号里的 10 位代码就是 Team ID
team_id_of() {
  printf '%s\n' "$1" | sed -nE 's/.*\(([A-Z0-9]{10})\)$/\1/p'
}

# 找 Developer ID Application 证书：只有一张直接用；多张让用户选
find_identity() {
  local list n i name choice
  if [ -n "${IDENTITY}" ]; then
    if valid_identities | grep -Fxq -- "${IDENTITY}"; then
      echo "   签名证书（--identity 指定）：${IDENTITY}"
      return 0
    fi
    die "钥匙串里没有这个有效的签名证书：${IDENTITY}"
  fi
  list="$(valid_identities | grep '^Developer ID Application:' || true)"
  [ -n "${list}" ] || die "钥匙串里没有 Developer ID Application 证书，无法正式签名。自用请用 ./start.sh build。"
  n="$(printf '%s\n' "${list}" | grep -c .)"
  if [ "${n}" -eq 1 ]; then
    IDENTITY="${list}"
  elif [ -t 0 ]; then
    echo "   有 ${n} 张 Developer ID Application 证书："
    i=0
    while IFS= read -r name; do
      i=$((i + 1))
      printf '     %d) %s\n' "${i}" "${name}"
    done <<< "${list}"
    printf '   选择签名证书 [1-%d]：' "${n}"
    read -r choice
    case "${choice}" in
      ''|*[!0-9]*|0) die "没有这一项：${choice}" ;;
    esac
    [ "${choice}" -le "${n}" ] || die "没有这一项：${choice}"
    IDENTITY="$(printf '%s\n' "${list}" | sed -n "${choice}p")"
  else
    die "有 ${n} 张 Developer ID Application 证书，但当前无法交互选择。请用 --identity 指定。"
  fi
  echo "   签名证书：${IDENTITY}"
}

# spctl：必须被 Gatekeeper 接受；走过公证时来源还必须是 Notarized Developer ID
verify_spctl() {
  local out
  if [ "${DRY}" -eq 1 ]; then
    echo "   将用 spctl 校验（要求 accepted）"
    return 0
  fi
  set +e
  out="$(spctl -a -t exec -vv "${APP}" 2>&1)"
  set -e
  echo "   ${out}"
  case "${out}" in
    *accepted*) ;;
    *) die "Gatekeeper 没有接受这个应用。" ;;
  esac
  if [ "${NOTARIZE}" -eq 1 ]; then
    case "${out}" in
      *source=Notarized\ Developer\ ID*) ;;
      *) die "Gatekeeper 的来源不是 Notarized Developer ID。" ;;
    esac
  fi
}

# 启动签好名的 app，3 秒后确认进程还在，再只关掉这一个实例（按路径找，不动日常版本）
smoke_test() {
  local exe pid
  exe="${DIR}/${APP}/Contents/MacOS/x1-browser-macos"
  if [ "${DRY}" -eq 1 ]; then
    echo "   将启动 ${APP}，3 秒后确认进程还在，再只关闭这一个实例"
    return 0
  fi
  open -n "${DIR}/${APP}"
  sleep 3
  set +e
  pid="$(pgrep -f "${exe}" | head -n 1)"
  set -e
  if [ -z "${pid}" ]; then
    die "冒烟启动失败：启动后 3 秒内进程已不在。可在终端直接运行 ${exe} 看输出。"
  fi
  echo "   已启动（PID ${pid}），关闭这一个实例"
  kill "${pid}"
}

summarize() {
  local zip="$1"
  if [ "${DRY}" -eq 1 ]; then
    echo "   产物：${zip}"
    return 0
  fi
  echo
  echo "✅ 发布完成"
  echo "   产物：${DIR}/${zip}"
  echo "   体积：$(du -sh "${zip}" | cut -f1)"
  echo "   SHA-256：$(shasum -a 256 "${zip}" | cut -d ' ' -f1)"
  open -R "${zip}"
}

while [ $# -gt 0 ]; do
  case "$1" in
    --skip-build)  SKIP_BUILD=1 ;;
    --no-notarize) NOTARIZE=0 ;;
    --dry-run)     DRY=1 ;;
    -h|--help)     usage; exit 0 ;;
    --identity)
      [ $# -ge 2 ] || die "--identity 后面要跟证书名"
      IDENTITY="$2"
      shift ;;
    --identity=*) IDENTITY="${1#--identity=}" ;;
    *) usage >&2; die "不认识的参数：$1" ;;
  esac
  shift
done

main() {
  local arch
  [ "$(uname -s)" = "Darwin" ] || die "只能在 macOS 上运行"
  VERSION="$(app_version)"
  [ -n "${VERSION}" ] || die "读不到版本号：crates/shell-macos/Cargo.toml"
  arch="$(uname -m)"
  ZIP="${STAGE}/X1Browser-${VERSION}-macos-${arch}.zip"

  step "前置检查"
  if [ "${DRY}" -eq 0 ]; then
    xcrun --find notarytool >/dev/null 2>&1 || die "找不到 Xcode 命令行工具里的 notarytool。请先执行：xcode-select --install"
  fi
  find_identity
  TEAM_ID="$(team_id_of "${IDENTITY}")"
  if [ "${NOTARIZE}" -eq 1 ]; then
    if [ "${DRY}" -eq 1 ]; then
      echo "   公证凭据配置名：${NOTARY_PROFILE}（Task 5 接入检测与引导）"
    fi
  fi
  echo "   版本 ${VERSION}，架构 ${arch}"

  step "构建打包"
  if [ "${SKIP_BUILD}" -eq 1 ]; then
    if [ "${DRY}" -eq 0 ] && [ ! -d "${BUNDLE}" ]; then
      die "--skip-build 需要 ${BUNDLE} 已存在；去掉这个参数先构建一次"
    fi
    echo "   跳过构建（--skip-build），使用 ${BUNDLE}"
  else
    run platform/macos/make-app.sh release
  fi

  step "准备暂存目录"
  if [ "${DRY}" -eq 1 ]; then
    echo "   将清空并重建 ${STAGE}/，把 ${BUNDLE} 复制进去"
  else
    rm -rf "${STAGE}"
    mkdir -p "${STAGE}"
    cp -R "${BUNDLE}" "${STAGE}/"
    [ -d "${APP}" ] || die "暂存失败：${APP} 不存在"
  fi

  step "签名"
  run codesign --force --sign "${IDENTITY}" --options runtime --timestamp --verbose=2 "${APP}"
  run codesign --verify --strict --verbose=2 "${APP}"

  if [ "${NOTARIZE}" -eq 1 ]; then
    step "提交 Apple 公证"
    run ditto -c -k --keepParent "${APP}" "${ZIP}"
    run xcrun notarytool submit "${ZIP}" --keychain-profile "${NOTARY_PROFILE}" --wait --output-format json
    step "装订"
    run xcrun stapler staple "${APP}"
    run xcrun stapler validate "${APP}"
  fi

  step "本地校验"
  run codesign --verify --strict --verbose=2 "${APP}"
  verify_spctl

  step "冒烟启动"
  smoke_test

  step "打 zip"
  run ditto -c -k --keepParent "${APP}" "${ZIP}"
  summarize "${ZIP}"
}

main
```

然后赋予执行权限：

```bash
chmod +x platform/macos/release.sh
```

- [ ] **Step 4: 运行测试，确认通过**

Run: `bash tests/start-sh.test.sh`
Expected: 全部 `ok`（本机有 Developer ID 证书，所以 release 的用例会执行而不是跳过）。

- [ ] **Step 5: 真实走一遍不公证的流程**

Run: `platform/macos/release.sh --no-notarize`
Expected: 依次打印 `▸ 前置检查` 到 `▸ 打 zip`，签名步骤输出 `...: replacing existing signature` 与 `valid on disk` / `satisfies its Designated Requirement`，spctl 输出含 `accepted` 和 `source=Developer ID`，冒烟启动打开一个 X1Browser 窗口并在 3 秒后自动关闭，最后 `✅ 发布完成` 并在 Finder 里定位到 `target/release-macos/X1Browser-0.2.0-macos-arm64.zip`。

如果冒烟启动失败：在终端直接运行 `target/release-macos/X1Browser.app/Contents/MacOS/x1-browser-macos`，看是否因 hardened runtime 退出（崩溃信息里会提到 `Code Signature` 或 `hardened`）。确认是这个原因后，在 `platform/macos/resources/mac/release.entitlements` 里只加确实需要的那一条（常见的候选是 `com.apple.security.cs.allow-unsigned-executable-memory`），给 `codesign` 加 `--entitlements platform/macos/resources/mac/release.entitlements`，并把这个决定告诉用户。

如果签名步骤因 `--timestamp` 联网失败（提示里含 `timestamp`），等一会儿重跑 `platform/macos/release.sh --skip-build --no-notarize`。

- [ ] **Step 6: 提交（默认跳过）**

仅当用户已明确同意提交时执行：

```bash
git add platform/macos/release.sh tests/start-sh.test.sh
git commit -m "脚本：新增 release.sh（Developer ID 签名 + 暂存 + 校验 + 冒烟启动 + zip）"
```

---

### Task 5: release.sh 的公证、装订与凭据引导

**Files:**
- Modify: `platform/macos/release.sh`（新增两个函数，并在 `main` 的两处占位接入）
- Test: `bash tests/start-sh.test.sh`（dry-run 用例不变，仍须通过）

**Interfaces:**
- Consumes: Task 4 的 `run`、`die`、`DRY`、`NOTARIZE`、`IDENTITY`、`TEAM_ID`、`ZIP`、`STAGE`、`NOTARY_PROFILE`。
- Produces: `ensure_notary_profile`（无参数，凭据可用时返回 0）、`submit_notarization <zip>`（状态为 `Accepted` 时返回 0，否则退出非 0）。

- [ ] **Step 1: 加测试（公证步骤的 dry-run 断言）**

Task 4 已经断言了 dry-run 里出现 `--keychain-profile x1browser-notary`。本任务再补两条：在 `tests/start-sh.test.sh` 的 release 用例块里，`assert_contains "公证配置名" …` 那一行之后追加：

```bash
  assert_contains "公证前先压缩" "${out}" "ditto -c -k --keepParent target/release-macos/X1Browser.app"
  assert_contains "公证后装订" "${out}" "xcrun stapler staple target/release-macos/X1Browser.app"
```

- [ ] **Step 2: 运行测试，确认这两条通过且其余不变**

Run: `bash tests/start-sh.test.sh`
Expected: 全部 `ok`。这两条断言覆盖的是 Task 4 已经写好的 dry-run 输出，所以此时就通过；它们的作用是防止本任务改动 `main` 时弄丢公证步骤。

- [ ] **Step 3: 实现凭据检测与引导**

在 `platform/macos/release.sh` 的 `find_identity` 函数之后插入：

```bash
# notarytool 的凭据存在钥匙串：服务名 com.apple.gke.notary.tool，账户名即配置名
notary_profile_in_keychain() {
  security find-generic-password -s com.apple.gke.notary.tool -a "${NOTARY_PROFILE}" >/dev/null 2>&1
}

# 保证公证凭据可用：已配置就直接用；没配置就引导配置一次
ensure_notary_profile() {
  local way apple_id team key_path key_id issuer
  if notary_profile_in_keychain; then
    return 0
  fi
  if [ "${DRY}" -eq 1 ]; then
    echo "   尚未配置公证凭据（正式运行时会引导配置，配置名 ${NOTARY_PROFILE}）"
    return 0
  fi
  # 钥匙串的存储方式万一与上面的查询不符，这里向 Apple 核实一次再决定要不要引导
  if xcrun notarytool history --keychain-profile "${NOTARY_PROFILE}" >/dev/null 2>&1; then
    return 0
  fi
  [ -t 0 ] || die "尚未配置公证凭据，且当前无法交互。请先手动执行：xcrun notarytool store-credentials ${NOTARY_PROFILE}"
  echo "   首次发布：把公证凭据存进登录钥匙串（配置名 ${NOTARY_PROFILE}），以后不再询问。"
  echo "     1) Apple ID + 应用专用密码（在 Apple 账户页的“登录与安全”里创建）"
  echo "     2) App Store Connect API Key（.p8 文件、Key ID、Issuer ID）"
  printf '   选择 [1/2]：'
  read -r way
  case "${way}" in
    1)
      printf '   Apple ID：'
      read -r apple_id
      printf '   Team ID [%s]：' "${TEAM_ID}"
      read -r team
      team="${team:-${TEAM_ID}}"
      # 不传 --password：由 notarytool 自己提示输入，不回显，也不会出现在命令行里
      echo "   接下来由 notarytool 提示输入应用专用密码（不回显）。"
      xcrun notarytool store-credentials "${NOTARY_PROFILE}" --apple-id "${apple_id}" --team-id "${team}"
      ;;
    2)
      printf '   .p8 文件路径：'
      read -r key_path
      printf '   Key ID：'
      read -r key_id
      printf '   Issuer ID：'
      read -r issuer
      xcrun notarytool store-credentials "${NOTARY_PROFILE}" --key "${key_path}" --key-id "${key_id}" --issuer "${issuer}"
      ;;
    *) die "没有这种方式：${way}" ;;
  esac
  xcrun notarytool history --keychain-profile "${NOTARY_PROFILE}" >/dev/null
  echo "   公证凭据已配置。"
}
```

- [ ] **Step 4: 实现公证提交**

紧接着插入：

```bash
# 提交 zip 并等待结果；只有 Accepted 才返回 0
submit_notarization() {
  local zip="$1" out id status
  if [ "${DRY}" -eq 1 ]; then
    run xcrun notarytool submit "${zip}" --keychain-profile "${NOTARY_PROFILE}" --wait --output-format json
    return 0
  fi
  echo "   已提交，等待 Apple 审核（通常几分钟）…"
  set +e
  out="$(xcrun notarytool submit "${zip}" --keychain-profile "${NOTARY_PROFILE}" --wait --output-format json 2>&1)"
  set -e
  printf '%s\n' "${out}" > "${STAGE}/notary-result.txt"
  id="$(printf '%s\n' "${out}" | sed -nE 's/^[[:space:]]*"id"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' | head -n 1)"
  status="$(printf '%s\n' "${out}" | sed -nE 's/^[[:space:]]*"status"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' | head -n 1)"
  if [ "${status}" = "Accepted" ]; then
    echo "   公证通过。"
    return 0
  fi
  if [ -n "${id}" ]; then
    xcrun notarytool log "${id}" --keychain-profile "${NOTARY_PROFILE}" > "${STAGE}/notary-log.json" 2>/dev/null || true
    echo "   Apple 返回的日志：${STAGE}/notary-log.json" >&2
    grep -E '"message"|"status"' "${STAGE}/notary-log.json" 2>/dev/null | head -n 5 >&2 || true
  fi
  printf '%s\n' "${out}" | tail -n 15 >&2
  die "公证没有通过（状态：${status:-未知}）。网络中断或超时可用 --skip-build 重试，不必重新编译。"
}
```

- [ ] **Step 5: 在 main 里接入**

把 `main` 里“前置检查”一段中的这两行：

```bash
    if [ "${DRY}" -eq 1 ]; then
      echo "   公证凭据配置名：${NOTARY_PROFILE}（Task 5 接入检测与引导）"
    fi
```

替换为：

```bash
    ensure_notary_profile
```

把“提交 Apple 公证”一段中的这一行：

```bash
    run xcrun notarytool submit "${ZIP}" --keychain-profile "${NOTARY_PROFILE}" --wait --output-format json
```

替换为：

```bash
    submit_notarization "${ZIP}"
```

- [ ] **Step 6: 运行测试与语法检查**

Run: `bash -n platform/macos/release.sh && bash tests/start-sh.test.sh`
Expected: 全部 `ok`；dry-run 的输出多出一行 `尚未配置公证凭据（正式运行时会引导配置，配置名 x1browser-notary）`。

- [ ] **Step 7: 核对 dry-run 的完整命令序列**

Run: `platform/macos/release.sh --dry-run`
Expected: 按顺序出现

```
   将执行： platform/macos/make-app.sh release
   将执行： codesign --force --sign Developer\ ID\ Application: … --options runtime --timestamp --verbose=2 target/release-macos/X1Browser.app
   将执行： codesign --verify --strict --verbose=2 target/release-macos/X1Browser.app
   将执行： ditto -c -k --keepParent target/release-macos/X1Browser.app target/release-macos/X1Browser-0.2.0-macos-arm64.zip
   将执行： xcrun notarytool submit target/release-macos/X1Browser-0.2.0-macos-arm64.zip --keychain-profile x1browser-notary --wait --output-format json
   将执行： xcrun stapler staple target/release-macos/X1Browser.app
   将执行： xcrun stapler validate target/release-macos/X1Browser.app
   将执行： codesign --verify --strict --verbose=2 target/release-macos/X1Browser.app
   将执行： ditto -c -k --keepParent target/release-macos/X1Browser.app target/release-macos/X1Browser-0.2.0-macos-arm64.zip
```

- [ ] **Step 8: 人工验收（由用户完成）**

真实公证会把应用上传到 Apple，无法自动测试。请用户运行 `./start.sh release`，首次会进入凭据引导；完成后确认打印 `公证通过。` 与 `✅ 发布完成`，并把 zip 拷到另一台没有开发环境的 Mac 上双击确认可直接打开。

实现者做完 Step 7 就停下来，把这个验收步骤交给用户，不要替用户运行真实公证。

- [ ] **Step 9: 提交（默认跳过）**

仅当用户已明确同意提交时执行：

```bash
git add platform/macos/release.sh tests/start-sh.test.sh
git commit -m "脚本：release.sh 接入 Apple 公证、装订与凭据引导"
```

---

### Task 6: README 以 start.sh 为入口

**Files:**
- Modify: `README.md:21-38`（macOS 小节）、`README.md:39` 之前（新增“发布”小节）、`README.md:111-115`（测试小节）

**Interfaces:**
- Consumes: Task 1–5 产出的 `./start.sh`、`./start.sh release`、`bash tests/start-sh.test.sh`。
- Produces: 无代码变更，仅文档。

- [ ] **Step 1: macOS 小节加入口说明**

在 `README.md` 的 `### macOS（Apple Silicon，macOS 12+）` 小节里，依赖说明两行之后、现有的第一个 ```` ```sh ```` 代码块之前插入：

````markdown
最省事的方式是根目录的 `./start.sh`：一个菜单，运行 / 构建 / 测试 / 签名打包发布 / 清理都在里面，选数字即可。

```sh
./start.sh            # 进入菜单
./start.sh build      # 不进菜单，直接执行一项后退出；-h 看全部动作
```

下面的脚本是菜单背后调用的，需要传网址、`--console` 这类选项时可以直接用：
````

- [ ] **Step 2: 新增“发布”小节**

在 `### Linux（银河麒麟 V10 SP1 aarch64）` 这一行之前插入（与 `### macOS` 同级）：

````markdown
### 发布（Developer ID 签名 + 公证）

`./start.sh release`（即 `platform/macos/release.sh`）依次做：构建打包 → 用钥匙串里的 Developer ID Application 证书签名（开启 hardened runtime）→ 提交 Apple 公证 → 装订 → 本地校验 → 冒烟启动 → 打成 `target/release-macos/X1Browser-<版本>-macos-arm64.zip`。版本号取自 `crates/shell-macos/Cargo.toml`。日常运行的 `target/bundle/X1Browser.app` 不会被改动。

首次使用要配一次公证凭据，脚本会引导并存进登录钥匙串（配置名 `x1browser-notary`），二选一：

- Apple ID + 应用专用密码（在 Apple 账户页的“登录与安全”里创建）
- App Store Connect API Key（`.p8` 文件、Key ID、Issuer ID）

`--skip-build` 复用已有产物重试公证；`--no-notarize` 只签名不上传；`--dry-run` 只看将执行什么。
````

- [ ] **Step 3: 测试小节补两行**

在 `README.md` 的 `## 测试` 代码块里，`cargo test -p lite-core -- --test-threads=1` 那一行之后插入：

```sh
./start.sh test                               # 同上，经由菜单入口
bash tests/start-sh.test.sh                   # start.sh / release.sh 的 dry-run 测试（不联网、不编译）
```

- [ ] **Step 4: 核对**

Run: `sed -n '19,50p' README.md; sed -n '/^## 测试/,/^## 资源占用/p' README.md`
Expected: macOS 小节开头是 `start.sh` 说明；`### 发布` 小节位于 macOS 与 Linux 小节之间；测试代码块有新增的两行。Markdown 里没有未闭合的代码围栏。

- [ ] **Step 5: 提交（默认跳过）**

仅当用户已明确同意提交时执行：

```bash
git add README.md
git commit -m "文档：README 以 start.sh 为入口，新增发布说明"
```

---

## 完成标准

- `bash tests/start-sh.test.sh` 全部通过。
- `bash -n start.sh platform/macos/release.sh platform/macos/make-app.sh` 无输出。
- `./start.sh` 能进菜单并交互。
- `platform/macos/release.sh --no-notarize` 在本机真实跑通，产物 zip 存在。
- `platform/macos/release.sh --dry-run` 输出的命令序列与 Task 5 Step 7 一致。
- 真实公证留给用户按 Task 5 Step 8 验收。
