#!/usr/bin/env python3
"""X1Browser macOS 应用图标生成器。

设计：macOS 圆角底板（近似 squircle）+ 蓝紫渐变 + 白色极简 L 标记。
需要 Pillow 与 numpy（开发机上有即可，不参与应用运行）。

用法：
    python3 platform/macos/resources/mac/make-icon.py
生成并覆盖同目录下的 x1-browser-macos.icns。
"""
import math
import os
import shutil
import subprocess
import tempfile

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

BASE = os.path.dirname(os.path.abspath(__file__))
OUT_ICNS = os.path.join(BASE, "x1-browser-macos.icns")

S = 2
W = H = 1024 * S
CX = CY = 512 * S
HALF = 448 * S


def make_base():
    # 近似 macOS 圆角矩形（squircle）
    n = 4.5
    pts = []
    for i in range(2048):
        a = 2 * math.pi * i / 2048
        c, sn = math.cos(a), math.sin(a)
        x = math.copysign(abs(c) ** (2 / n), c) * HALF
        y = math.copysign(abs(sn) ** (2 / n), sn) * HALF
        pts.append((CX + x, CY + y))

    shape = Image.new("L", (W, H), 0)
    ImageDraw.Draw(shape).polygon(pts, fill=255)

    yy, xx = np.mgrid[0:H, 0:W]
    t = ((xx + yy) / (W + H)).astype(np.float32)
    top = np.array([96, 153, 250], dtype=np.float32)      # #6099FA
    bottom = np.array([30, 70, 180], dtype=np.float32)    # #1E46B4
    rgb = top[None, None, :] * (1 - t[..., None]) + bottom[None, None, :] * t[..., None]
    dx = (xx - CX * 0.55) / HALF
    dy = (yy - CY * 0.55) / HALF
    glow = np.clip(1.0 - np.sqrt(dx * dx + dy * dy), 0, 1) ** 2 * 0.18
    rgb += glow[..., None] * 255
    rgb = np.clip(rgb, 0, 255).astype(np.uint8)
    img = Image.fromarray(rgb, "RGB").convert("RGBA")

    out = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    # 轻微投影
    sh = Image.new("L", (W, H), 0)
    ImageDraw.Draw(sh).polygon([(x, y + 10 * S) for x, y in pts], fill=110)
    sh = sh.filter(ImageFilter.GaussianBlur(12 * S))
    shadow = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    shadow.paste((10, 20, 50), (0, 0, W, H), sh)
    out = Image.alpha_composite(out, shadow)
    out.paste(img, (0, 0), shape)

    # 白色 L + 小圆点
    fg = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    d = ImageDraw.Draw(fg)
    white = (255, 255, 255, 250)
    thick = 40 * S
    x0, y0 = 392 * S, 330 * S
    d.rounded_rectangle([x0, y0, x0 + thick, y0 + 310 * S], radius=20 * S, fill=white)
    d.rounded_rectangle([x0, y0 + 230 * S, x0 + 280 * S, y0 + 310 * S], radius=20 * S, fill=white)
    d.ellipse([596 * S, 344 * S, 596 * S + 64 * S, 344 * S + 64 * S], fill=white)
    out = Image.alpha_composite(out, fg)
    return out


def main():
    img = make_base()
    tmp = tempfile.mkdtemp(prefix="lite-iconset-")
    iconset = os.path.join(tmp, "x1-browser-macos.iconset")
    os.makedirs(iconset)
    for size in (16, 32, 128, 256, 512):
        for scale in (1, 2):
            px = size * scale
            name = f"icon_{size}x{size}" + ("@2x" if scale == 2 else "") + ".png"
            img.resize((px, px), Image.LANCZOS).save(os.path.join(iconset, name))
    shutil.rmtree(OUT_ICNS, ignore_errors=True)
    subprocess.run(["iconutil", "-c", "icns", iconset, "-o", OUT_ICNS], check=True)
    shutil.rmtree(tmp, ignore_errors=True)
    print(f"已生成 {OUT_ICNS} ({os.path.getsize(OUT_ICNS)} 字节)")


if __name__ == "__main__":
    main()
