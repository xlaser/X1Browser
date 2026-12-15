#!/usr/bin/env bash
# 安装桌面集成（图标 + .desktop），仅写入用户目录，不动系统
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$DIR/../.." && pwd)"

install -d ~/.local/share/applications ~/.local/share/icons
# 旧版装过的桌面项和图标会留下一个失效的入口，先清掉
rm -f ~/.local/share/applications/LiteBrowser.desktop ~/.local/share/icons/lite-browser.svg
install -m 644 "$ROOT/assets/x1-browser.svg" ~/.local/share/icons/x1-browser.svg
install -m 644 "$DIR/X1Browser.desktop" ~/.local/share/applications/

echo "已安装：~/.local/share/applications/X1Browser.desktop"
echo "在开始菜单（网络分类）中可找到『X1 Browser』"
