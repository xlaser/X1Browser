#!/usr/bin/env bash
# cefsimple —— CEF 156 原生 Chromium 窗口（无壳、无标签栏，单页一窗）
# 这是验证"CEF 156 在本机窗口模式可用"的最小示例，也是此前被 keyring
# 卡死误判的元凶复现。依赖 bundle 目录（make-dist.sh 产出的同款运行时）。
set -euo pipefail
BUNDLE=/data/Project/devKits/lite-target/bundle
cd "$BUNDLE"

# 必须参数与 x1-browser 相同（gbm 覆盖/软渲染/无 root/绕 keyring）
export DISPLAY=${DISPLAY:-:0}
export LD_LIBRARY_PATH="$BUNDLE${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec ./cefsimple \
    --ozone-platform=x11 \
    --disable-gpu \
    --no-sandbox --no-zygote \
    --password-store=basic \
    --cache-path=/tmp/cefsimple-cache \
    "${@:-https://www.baidu.com}"
