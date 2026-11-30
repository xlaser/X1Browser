#!/usr/bin/env bash
# 打包 x1-browser 运行时目录 dist/（二进制 + CEF 运行库 + 资源 + gbm 覆盖）
# 用法: ./make-dist.sh [debug|release]   默认 debug
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"   # 项目根
PROFILE="${1:-debug}"
CEF="$DIR/cef/cef-dist"
SYSROOT="$DIR/platform/linux/sysroot/root"
DIST="$DIR/dist"

export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CEF_PATH="$CEF"
export CARGO_TARGET_DIR=/data/Project/devKits/lite-target
export PKG_CONFIG_PATH="$SYSROOT/usr/lib/aarch64-linux-gnu/pkgconfig:$SYSROOT/usr/share/pkgconfig:/usr/lib/aarch64-linux-gnu/pkgconfig:/usr/share/pkgconfig"
export LIBRARY_PATH="$SYSROOT/usr/lib/aarch64-linux-gnu"

echo "[dist] cargo build ($PROFILE)"
cd "$DIR"
if [ "$PROFILE" = "release" ]; then
    cargo build --release -p x1-browser
else
    cargo build -p x1-browser
fi

BIN="$CARGO_TARGET_DIR/$PROFILE/x1-browser"
[ -x "$BIN" ] || { echo "二进制不存在: $BIN"; exit 1; }

echo "[dist] 组装 $DIST"
mkdir -p "$DIST/locales"
# 二进制
cp -f "$BIN" "$DIST/x1-browser"
# CEF 运行库（libcef.so 2.5G，硬链接零拷贝——同 /data 分区）
for f in "$CEF"/Release/*; do ln -f "$f" "$DIST/$(basename "$f")"; done
# 资源（pak/icudtl/locales）
for f in "$CEF"/Resources/*; do [ -f "$f" ] && ln -f "$f" "$DIST/$(basename "$f")"; done
if [ -d "$CEF/Resources/locales" ]; then
    for f in "$CEF"/Resources/locales/*; do ln -f "$f" "$DIST/locales/$(basename "$f")"; done
fi
# 关键覆盖：麒麟把 libgbm 指到 Mali 定制版（缺 gbm_bo_map），放 mesa 原版
cp -f /lib/aarch64-linux-gnu/libgbm.so.1.0.0 "$DIST/libgbm.so.1"

echo "[dist] 完成: $DIST"
echo "[dist] 启动: $DIR/platform/linux/run.sh [url]  |  软渲染: LITE_SOFTWARE=1 $DIR/platform/linux/run.sh"
