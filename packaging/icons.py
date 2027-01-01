"""Draws icon.svg as icon.png and icon.ico. Needs Pillow. Run it after changing the icon."""

from pathlib import Path

from PIL import Image, ImageDraw

HERE = Path(__file__).parent
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
SCALE = 24
LEFT, SIDE = 18, 72


def place(x, y):
    return (x - LEFT) * SCALE, (y - LEFT) * SCALE


def dot(draw, x, y, radius, color):
    x, y = place(x, y)
    r = radius * SCALE
    draw.ellipse((x - r, y - r, x + r, y + r), fill=color)


def stroke(draw, start, curves, width, color):
    for a, b, end in curves:
        for i in range(401):
            t = i / 400
            x, y = (
                (1 - t) ** 3 * p + 3 * (1 - t) ** 2 * t * q + 3 * (1 - t) * t * t * r + t**3 * s
                for p, q, r, s in zip(start, a, b, end)
            )
            dot(draw, x, y, width / 2, color)
        start = end


def main():
    big = Image.new("RGBA", (SIDE * SCALE,) * 2)
    draw = ImageDraw.Draw(big)
    draw.rounded_rectangle((0, 0, big.width - 1, big.height - 1), 15 * SCALE, fill="#151519")
    first = [((38, 60), (44, 78), (54, 68)), ((62, 60), (56, 50), (60, 44))]
    stroke(draw, (30, 71), first, 9, "#F0965F")
    stroke(draw, (60, 44), [((64, 58), (60, 74), (76, 70))], 6, "#E2E0DC")
    dot(draw, 63, 31, 5.5, "#E2E0DC")
    pictures = [big.resize((size, size), Image.Resampling.LANCZOS) for size in SIZES]
    pictures[-1].save(HERE / "icon.png", optimize=True)
    pictures[-1].save(
        HERE / "icon.ico", sizes=[(s, s) for s in SIZES], append_images=pictures[:-1]
    )


main()
