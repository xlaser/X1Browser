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

# notarytool 的凭据存在钥匙串里，但 service/account 的命名在不同 macOS 版本上
# 不固定（`security find-generic-password` 查不到不代表没配），所以直接用
# notarytool history 做一次真实校验（会联网；dry-run 不联网，只提示无法确认）。
notary_profile_works() {
  xcrun notarytool history --keychain-profile "${NOTARY_PROFILE}" >/dev/null 2>&1
}

# 保证公证凭据可用：已配置就直接用；没配置就引导配置一次
ensure_notary_profile() {
  local way apple_id team key_path key_id issuer
  if [ "${DRY}" -eq 1 ]; then
    echo "   dry-run 未联网校验公证凭据；正式运行会用「notarytool history」确认（配置名 ${NOTARY_PROFILE}）"
    return 0
  fi
  if notary_profile_works; then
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

# 提交 zip 并等待结果；只有 Accepted 才返回 0
submit_notarization() {
  local zip="$1" out id status
  if [ "${DRY}" -eq 1 ]; then
    run xcrun notarytool submit "${zip}" --keychain-profile "${NOTARY_PROFILE}" --wait --output-format json
    return 0
  fi
  echo "   已提交，等待 Apple 审核通过（通常几分钟）…"
  set +e
  out="$(xcrun notarytool submit "${zip}" --keychain-profile "${NOTARY_PROFILE}" --wait --output-format json 2>&1)"
  set -e
  printf '%s\n' "${out}" > "${STAGE}/notary-result.txt"
  # notarytool 的 JSON 可能是单行，也可能是多行缩进格式（不同版本/终端下不同），
  # 解析时不要锚定行首，单行和多行都能取到。
  id="$(printf '%s\n' "${out}" | sed -nE 's/.*"id"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' | head -n 1)"
  status="$(printf '%s\n' "${out}" | sed -nE 's/.*"status"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' | head -n 1)"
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
    ensure_notary_profile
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
    submit_notarization "${ZIP}"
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
