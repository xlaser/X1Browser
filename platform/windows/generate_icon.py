"""从透明 PNG 母版生成 Windows 多尺寸 ICO；命令行入口是 generate-icon.py。

正常构建不运行本脚本，也不需要 Pillow。母版是 assets/x1-browser.png。
"""

from argparse import ArgumentParser
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

SIZES = (16, 20, 24, 32, 40, 48, 64, 96, 128, 256)


def save_preview(image: Image.Image, path: Path) -> None:
    """一张同时看大图和真实小尺寸的预览；预览文件不进仓库，路径由调用方给。"""
    preview = Image.new("RGBA", (900, 390), (239, 242, 247, 255))
    d = ImageDraw.Draw(preview)
    font = ImageFont.load_default()
    large = image.resize((300, 300), Image.Resampling.LANCZOS)
    preview.alpha_composite(large, (35, 45))
    d.text((35, 20), "X1Browser application icon - transparent background", fill=(36, 49, 72, 255), font=font)
    x, y = 390, 65
    for size in SIZES:
        icon = image.resize((size, size), Image.Resampling.LANCZOS)
        preview.alpha_composite(icon, (x, y))
        d.text((x, y + size + 8), f"{size}px", fill=(66, 78, 98, 255), font=font)
        x += max(size + 34, 72)
        if x > 830:
            x, y = 390, y + 145
    path.parent.mkdir(parents=True, exist_ok=True)
    preview.convert("RGB").save(path)


def main() -> None:
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--preview", type=Path, help="额外输出大图与小尺寸对照 PNG")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    master = root / "assets" / "x1-browser.png"
    output = root / "assets" / "x1-browser.ico"
    with Image.open(master) as source:
        image = source.convert("RGBA")
    if image.size != (1024, 1024):
        raise ValueError(f"图标母版必须是 1024×1024，现在是 {image.size}")
    if image.getchannel("A").getextrema()[0] != 0:
        raise ValueError("图标母版必须保留透明背景")
    image.save(output, format="ICO", sizes=[(size, size) for size in SIZES])
    print(f"已生成 {output}（{', '.join(str(size) for size in SIZES)} px，透明背景）")
    if args.preview:
        save_preview(image, args.preview)
        print(f"已生成预览 {args.preview}")


if __name__ == "__main__":
    main()
