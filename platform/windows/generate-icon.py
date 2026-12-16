#!/usr/bin/env python3
"""从透明 PNG 母版重新生成 Windows 应用图标（需要 Pillow；正常构建不需要）。

用法：python platform/windows/generate-icon.py [--preview 预览.png]
母版是 assets/x1-browser.png；输出 assets/x1-browser.ico，保留透明背景。
"""

from generate_icon import main

if __name__ == "__main__":
    main()
