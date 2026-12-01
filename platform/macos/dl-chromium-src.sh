#!/usr/bin/env bash
# Chromium 源码 tarball 分段下载（8 段边界、3 路并发、无限续传，经 SOCKS5 代理）
# 用于自编译含 H.264/AAC 的 CEF（proprietary_codecs）。
# 代理波动时 8 路全开反而每路都断；3 路并发 + 无限续传最终必定下完。
# 用法: ./dl-chromium-src.sh [版本] [字节数]   默认 158.0.8127.0 / 4624935036
set -uo pipefail
VERSION="${1:-158.0.8127.0}"
SIZE="${2:-4624935036}"
URL="https://storage.googleapis.com/chromium-browser-official/chromium-${VERSION}.tar.xz"
N=8
CONC=3
PROXY="--socks5-hostname 127.0.0.1:1080"
OUT=/Volumes/Develop/chromium-src
mkdir -p "$OUT/parts"

echo "[dl] ${VERSION}，总 $((SIZE/1048576)) MB，${N} 段 / ${CONC} 路并发"

download_part() {
  local i=$1
  local start=$((SIZE * i / N))
  local end=$((SIZE * (i+1) / N - 1))
  local expected=$((end - start + 1))
  local attempt=0
  while true; do
    local have=$(stat -f%z "$OUT/parts/part$i" 2>/dev/null || echo 0)
    if [ "$have" -ge "$expected" ]; then
      echo "[dl] part$i 完成 ($have)"; return 0
    fi
    attempt=$((attempt + 1))
    local from=$((start + have))
    curl -s --retry 3 --max-time 7200 $PROXY -r "$from-$end" "$URL" >> "$OUT/parts/part$i" 2>/dev/null
    have=$(stat -f%z "$OUT/parts/part$i" 2>/dev/null || echo 0)
    if [ "$have" -ge "$expected" ]; then
      echo "[dl] part$i 完成 ($have)"; return 0
    fi
    echo "[dl] part$i 第 ${attempt} 轮 $have/${expected}，续传"
    sleep 3
  done
}

for i in $(seq 0 $((N-1))); do
  while [ "$(jobs -rp | wc -l)" -ge "$CONC" ]; do sleep 2; done
  download_part "$i" &
done
wait

total=0
for i in $(seq 0 $((N-1))); do
  s=$(stat -f%z "$OUT/parts/part$i" 2>/dev/null || echo 0); total=$((total + s))
done
if [ "$total" -ne "$SIZE" ]; then
  echo "[dl] 总大小不符 $total / ${SIZE}（重跑可续传）"; exit 1
fi

echo "[dl] 全部分段完成，合并..."
cat "$OUT/parts/part0" "$OUT/parts/part1" "$OUT/parts/part2" "$OUT/parts/part3" \
    "$OUT/parts/part4" "$OUT/parts/part5" "$OUT/parts/part6" "$OUT/parts/part7" \
    > "$OUT/chromium-${VERSION}.tar.xz"
echo "[dl] 完成: $OUT/chromium-${VERSION}.tar.xz ($(stat -f%z "$OUT/chromium-${VERSION}.tar.xz") 字节)"
rm -rf "$OUT/parts"