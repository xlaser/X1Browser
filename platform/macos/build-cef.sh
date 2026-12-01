#!/usr/bin/env bash
# 自编译含 H.264/AAC 的 CEF 158（Chromium 158.0.8127.0，proprietary_codecs=true）
# 已在 macOS 26 / Apple Silicon (M5 Max) 完整验证通过（2026-12-01）。
#
# 核心经验：Chromium 源码 tarball 是为 Linux 打包的，所有平台工具（cpython3/
# ninja/gn/libclang/esbuild/go/llvm-otool）都是 Linux 版或缺失，必须逐个换成
# mac-arm64 版；gclient 路径因子模块无 .git 走不通，全部手动获取。
#
# 前置：代理可用（PAC → SOCKS5 127.0.0.1:1080，必须远程 DNS socks5h）、
#       Xcode（含 Metal Toolchain）、cmake、ninja。
# 用法：./build-cef.sh [--from-step N]
set -euo pipefail

PROXY="--socks5-hostname 127.0.0.1:1080"
export https_proxy=socks5h://127.0.0.1:1080 HTTPS_PROXY=socks5h://127.0.0.1:1080
export HTTP_PROXY=socks5h://127.0.0.1:1080 all_proxy=socks5h://127.0.0.1:1080
export SSL_CERT_FILE=/etc/ssl/cert.pem   # python.org 版 Python 缺系统 CA
export PATH="/Volumes/Develop/depot_tools:$PATH"
export DEPOT_TOOLS_UPDATE=0

VERSION=158.0.8127.0
CEF_REV=d92ea14   # cef-rs 158.0.0+158.0.6 对应的 cef master commit（API 15800）
CLANG_VER=llvmorg-24-init-14453-ge063be79-1
RUST_VER=8a9dd7abdf013ec10cfeaaa3685feba18ef1c90c-1-llvmorg-24-init-14453-ge063be79
ROOT=/Volumes/Develop/chromium
SRC="$ROOT/src"
TARBALL=/Volumes/Develop/chromium-src/chromium-${VERSION}.tar.xz
DIST=/Volumes/Develop/cef-binary-distrib/cef_binary_158.0.0-master.3749+g${CEF_REV}+chromium-${VERSION}_macosarm64_minimal
CDS=https://commondatastorage.googleapis.com/chromium-browser-clang/Mac_arm64
GCS=https://storage.googleapis.com
STEP="${2:-1}"

dl() {  # dl <url> <out>  续传重试（代理波动会断）
  local i; for i in 1 2 3 4 5 6 7 8; do curl -s -L -C - --retry 3 $PROXY -o "$2" "$1" && return 0; sleep 2; done; return 1
}

# ---------- 1. 源码 ----------
if [ "$STEP" -le 1 ]; then
  [ -f "$TARBALL" ] || ./platform/macos/dl-chromium-src.sh
  [ -d "$SRC" ] || { mkdir -p "$ROOT"; tar -xJf "$TARBALL" -C "$ROOT"; mv "$ROOT/chromium-${VERSION}" "$SRC"; }
  cd "$SRC" && { [ -d .git ] || git init -q; git commit -q --allow-empty -m "snapshot" 2>/dev/null || true; }
  [ -d "$SRC/cef" ] || cp -a /Volumes/Develop/cef-src "$SRC/cef"   # 必须保留 cef/.git（version_manager 需要）
  echo "[1/6] 源码就绪"
fi

# ---------- 2. 工具链（全部手动，替换 Linux 版）----------
if [ "$STEP" -le 2 ]; then
  cd "$SRC"
  # clang（官方包是精简版，不含 llvm-otool/nm，用 Xcode 的符号链接补）
  [ -f third_party/llvm-build/Release+Asserts/bin/clang ] || {
    dl "$CDS/clang-${CLANG_VER}-1.tar.xz" /tmp/clang.tar.xz
    mkdir -p third_party/llvm-build/Release+Asserts && tar -xJf /tmp/clang.tar.xz -C third_party/llvm-build/Release+Asserts; }
  ln -sf "$(xcrun -f otool)" third_party/llvm-build/Release+Asserts/bin/llvm-otool
  ln -sf "$(xcrun -f nm)"    third_party/llvm-build/Release+Asserts/bin/llvm-nm
  # libclang（V8 代码生成）
  [ -f third_party/llvm-libclang/bindings/python/clang/cindex.py ] || {
    dl "$CDS/rust-libclang-${RUST_VER}.tar.xz" /tmp/libclang.tar.xz
    mkdir -p third_party/llvm-libclang && tar -xJf /tmp/libclang.tar.xz -C third_party/llvm-libclang; }
  # rust
  [ -f third_party/rust-toolchain/bin/rustc ] || {
    dl "$CDS/rust-toolchain-${RUST_VER}.tar.xz" /tmp/rust.tar.xz
    mkdir -p third_party/rust-toolchain && tar -xJf /tmp/rust.tar.xz -C third_party/rust-toolchain; }
  # node（Chromium 期望 node/mac_arm64/node-darwin-arm64/bin/node）
  [ -f third_party/node/mac_arm64/node-darwin-arm64/bin/node ] || {
    dl "$GCS/chromium-nodejs/6661e9b9bd7df6b45daf506c82d06d303597cb27" /tmp/node.tar.gz
    mkdir -p third_party/node/mac_arm64 && tar -xzf /tmp/node.tar.gz -C third_party/node/mac_arm64; }
  # gn / ninja / cpython3 / typescript / angle-metal（cipd）
  [ -f buildtools/mac/gn ] || cipd install gn/gn/mac-arm64 git_revision:938087829fcbcc8fd87835ee301dd522c7637685 -root buildtools/mac
  [ -x third_party/ninja/ninja ] || { file third_party/ninja/ninja | grep -q Mach-O || {
    rm -rf /tmp/ninja-cipd; cipd install infra/3pp/tools/ninja/mac-arm64 version:3@1.12.1.chromium.4 -root /tmp/ninja-cipd
    cp /tmp/ninja-cipd/ninja third_party/ninja/ninja; }; }
  file third_party/cpython3/host/bin/python3 2>/dev/null | grep -q Mach-O || {
    rm -rf third_party/cpython3/host; cipd install infra/3pp/tools/cpython3/mac-arm64 version:3@3.11.9.chromium.38 -root third_party/cpython3/host; }
  [ -f third_party/typescript/mac-arm64/src/lib/tsc ] || cipd install chromium/third_party/typescript/mac-arm64 version:2@7.0.2 -root third_party/typescript/mac-arm64/src
  [ -f ui/gl/resources/angle-metal/gpu_shader_cache.bin ] || cipd install chromium/gpu/angle-metal-shader-libraries S0FPOVKrgaiqyuR20SSHiPorLgYez29bfwEdKBobUMMC -root ui/gl/resources/angle-metal
  # esbuild（devtools-frontend 用 Chromium 单独打包的那份，不是 npm 的）
  [ -f third_party/devtools-frontend/src/third_party/esbuild/esbuild ] && file third_party/devtools-frontend/src/third_party/esbuild/esbuild | grep -q Mach-O || {
    rm -rf /tmp/esb; cipd install infra/3pp/tools/esbuild/mac-arm64 version:3@0.28.2.chromium.2 -root /tmp/esb
    cp /tmp/esb/esbuild third_party/devtools-frontend/src/third_party/esbuild/esbuild; }
  # npm 的 @esbuild/darwin-arm64（tarball 的 node_modules 只有 Linux 版）
  [ -f third_party/devtools-frontend/src/node_modules/@esbuild/darwin-arm64/bin/esbuild ] || {
    dl "https://registry.npmjs.org/@esbuild/darwin-arm64/-/darwin-arm64-0.28.2.tgz" /tmp/esb.tgz
    mkdir -p third_party/devtools-frontend/src/node_modules/@esbuild/darwin-arm64
    tar -xzf /tmp/esb.tgz -C third_party/devtools-frontend/src/node_modules/@esbuild/darwin-arm64 --strip-components=1; }
  # Go（Dawn/WebGPU 代码生成，dawn 期望 1.26.6）
  [ -f third_party/dawn/tools/golang/mac-arm64/bin/go ] || {
    dl "https://go.dev/dl/go1.26.6.darwin-arm64.tar.gz" /tmp/go.tar.gz
    mkdir -p third_party/dawn/tools/golang/mac-arm64 && tar -xzf /tmp/go.tar.gz -C third_party/dawn/tools/golang/mac-arm64 --strip-components=1; }
  # Metal Toolchain（ANGLE Metal 着色器编译）
  xcrun -sdk macosx metal --version &>/dev/null || xcodebuild -downloadComponent MetalToolchain
  rm -f /tmp/clang.tar.xz /tmp/libclang.tar.xz /tmp/rust.tar.xz /tmp/node.tar.gz /tmp/esb.tgz /tmp/go.tar.gz
  echo "[2/6] 工具链就绪"
fi

# ---------- 3. CEF 版本头 + 补丁 + args.gn ----------
if [ "$STEP" -le 3 ]; then
  cd "$SRC/cef"
  python3 tools/version_manager.py -u --fast-check
  python3 tools/patcher.py            # 118 补丁，非 git 目录自动回退 patch 命令
  GN_DEFINES='proprietary_codecs=true ffmpeg_branding="Chrome"' python3 tools/gclient_hook.py
  grep -q 'proprietary_codecs=true' "$SRC/out/Release_GN_arm64/args.gn" || { echo "❌ proprietary_codecs 未生效"; exit 1; }
  rm -rf "$SRC/out/Debug_GN_arm64"
  echo "[3/6] GN 配置就绪（proprietary_codecs=true ✓）"
fi

# ---------- 4. 编译 ----------
if [ "$STEP" -le 4 ]; then
  cd "$SRC" && ninja -C out/Release_GN_arm64 cef
  echo "[4/6] 编译完成"
fi

# ---------- 5. 打包 binary distribution ----------
if [ "$STEP" -le 5 ]; then
  cd "$SRC/cef" && python3 tools/make_distrib.py --minimal --ninja-build --arm64-build \
      --output-dir /Volumes/Develop/cef-binary-distrib --no-symbols --no-archive --no-docs --no-sandbox
  cp "$SRC/cef/cef_api_versions.json" "$DIST/"
  cat > "$DIST/archive.json" <<EOF
{"type":"minimal","name":"$(basename "$DIST").tar.bz2","sha1":"0000000000000000000000000000000000000000"}
EOF
  # cef-rs 的 bundle() 从 CEF_PATH 根找 framework；distribution 在 Release/ 下
  ln -sfn "Release/Chromium Embedded Framework.framework" "$DIST/Chromium Embedded Framework.framework"
  echo "[5/6] 分发包就绪: $DIST"
fi

# ---------- 6. 用自编译 CEF 重建 X1Browser ----------
if [ "$STEP" -le 6 ]; then
  cd /Volumes/Develop/Projects/X1Browser
  CEF_PATH="$DIST" cargo run -p shell-macos --bin bundle-macos -- --no-run
  echo "[6/6] X1Browser 已用自编译 CEF 打包: target/bundle/x1-browser-macos.app"
fi
echo "✅ 全部完成"