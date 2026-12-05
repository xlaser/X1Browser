#!/usr/bin/env bash
# 打包 macOS .app（WKWebView 版：系统框架，零打包引擎）。
# 产物 target/bundle/X1Browser.app，双击运行。
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$DIR"
PROFILE="${1:-release}"

# 版本号只写在一处：crates/shell-macos/Cargo.toml（release.sh 打 zip 时也读它）
VERSION="$(sed -nE 's/^version *= *"([^"]+)"/\1/p' crates/shell-macos/Cargo.toml | head -n 1)"
[ -n "${VERSION}" ] || { echo "读不到版本号: crates/shell-macos/Cargo.toml"; exit 1; }

case "$PROFILE" in
  release) cargo build --release -p shell-macos ;;
  debug)   cargo build -p shell-macos ;;
  *) echo "用法: $0 [release|debug]"; exit 1 ;;
esac
BIN="target/$PROFILE/x1-browser-macos"
[ -x "$BIN" ] || { echo "二进制不存在: $BIN"; exit 1; }

APP="target/bundle/X1Browser.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/x1-browser-macos"
[ -f platform/macos/resources/mac/x1-browser-macos.icns ] && \
  cp platform/macos/resources/mac/x1-browser-macos.icns "$APP/Contents/Resources/"

# 广告过滤的完整规则随应用分发（首次启动无需联网；GPLv3，LICENSES.md 一起带上）
if [ -d platform/macos/resources/adblock ]; then
  cp -R platform/macos/resources/adblock "$APP/Contents/Resources/"
fi

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>X1Browser</string>
  <key>CFBundleDisplayName</key><string>X1Browser</string>
  <key>CFBundleIdentifier</key><string>com.x1browser.app</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleExecutable</key><string>x1-browser-macos</string>
  <key>CFBundleIconFile</key><string>x1-browser-macos</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsArbitraryLoads</key><true/>
  </dict>
</dict>
</plist>
EOF

# ad-hoc 签名（Apple Silicon 要求）
codesign --force --deep --sign - "$APP" 2>/dev/null

# 记下这份产物是哪种构建，run-macos.sh 据此判断要不要重新打包
echo "$PROFILE" > target/bundle/.profile

echo "✅ 打包完成: $APP"
du -sh "$APP" | awk '{print "   体积:", $1}'
echo "   运行: open $APP"