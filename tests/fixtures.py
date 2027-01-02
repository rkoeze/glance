"""Regenerate the small, shared correctness fixtures: uv run --with pillow --with pypng tests/fixtures.py."""
import json
from pathlib import Path

import png
from PIL import Image, ImageDraw, ImageOps

root = Path(__file__).parent / "fixtures"
root.mkdir(exist_ok=True)
grid = Image.new("RGB", (5, 3))
grid.putdata([(i + 1, 0, 0) for i in range(15)])
cases = []
for n in range(1, 9):
    exif = Image.Exif()
    exif[274] = n
    name = f"exif-{n}.png"
    grid.save(root / name, exif=exif)
    upright = ImageOps.exif_transpose(Image.open(root / name))
    cases.append(dict(file=name, orientation=n, width=upright.width, height=upright.height,
                      red=list(upright.getchannel("R").get_flattened_data())))

grid.save(root / "grid.webp", lossless=True)
grid.save(root / "oriented.webp", lossless=True, exif=exif)
grid.save(root / "baseline.jpg", quality=95)
grid.save(root / "progressive.jpg", quality=95, progressive=True, exif=exif)
grid.convert("L").save(root / "gray.jpg")
for name in ["grid.webp", "oriented.webp", "baseline.jpg", "progressive.jpg", "gray.jpg"]:
    image = Image.open(root / name)
    upright = ImageOps.exif_transpose(image)
    cases.append(dict(file=name, orientation=image.getexif().get(274, 1), width=upright.width, height=upright.height))
rows = ",\n".join(f"  {json.dumps(case)}" for case in cases)
(root / "cases.json").write_text(f"[\n{rows}\n]\n")

with (root / "interlaced.png").open("wb") as f:
    png.Writer(5, 3, greyscale=True, interlace=True).write(f, [list(range(i, i + 5)) for i in [1, 6, 11]])
with (root / "gray16.png").open("wb") as f:
    png.Writer(3, 1, greyscale=True, bitdepth=16).write(f, [[0, 257, 65535]])

alpha = Image.new("RGBA", (3, 1))
alpha.putdata([(255, 0, 0, 0), (0, 0, 255, 255), (0, 255, 0, 255)])
alpha.save(root / "alpha.png")
alpha.save(root / "animated.png", save_all=True, append_images=[alpha.transpose(Image.Transpose.FLIP_LEFT_RIGHT)])
alpha.save(root / "animated.webp", save_all=True, append_images=[alpha.transpose(Image.Transpose.FLIP_LEFT_RIGHT)])

screen = Image.new("RGB", (3840, 2160), "#deface")
draw = ImageDraw.Draw(screen)
for x in range(1200, 1920):
    draw.line((x, 300, x, 779), fill=(x % 256, 100, 200))
draw.rectangle((1200, 300, 1919, 779), outline="black")
screen.save(root / "screen.png")
