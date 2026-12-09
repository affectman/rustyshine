"""Render the family mark, the chevron of the panel's logo, into icons.

The mark is the panel's own SVG (ui/src/shared/ui/Icon.tsx): the path
M4 22 L15 6 L26 22 in a 30-unit box, a 3-unit round stroke. ui/public/favicon.svg
is the same drawing for the browser tab. Rustyshine's chevron is amber;
Rustylight's is moonlight, silver at the apex turning blue at the feet. This
script writes the raster copies:

  bare amber chevron, for the tray
    src/platform/windows/native/rustyshine-tray.ico   Windows notification area
    src/platform/macos/rustyshine_tray.png            macOS menu bar (18 pt, @2x)
  the chevron on a graphite tile, the application icon of both apps
    src/platform/windows/native/rustyshine.ico        rustyshine.exe and Setup
    with --rustylight <repo>, for the Rustylight client (moonlight chevron):
    clients/desktop/packaging/windows/rustylight.ico  rustylight.exe
    clients/desktop/packaging/macos/Rustylight.icns   the macOS bundle
    clients/webos/packaging/icon.png                  LG launcher, 80 px
    clients/webos/packaging/icon_large.png            LG launcher, 130 px
    clients/webos/packaging/splash.png                LG splash, the tile on graphite

Each size is drawn on its own, supersampled and box-filtered, so small icons
stay sharp; strokes keep at least two pixels. The Android launcher icon and TV
banner of Rustylight are vector drawables with the same geometry and colours.

Usage: python scripts/render-mark.py [--rustylight ../rustylight]
"""
import argparse
import io
import struct
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parents[1]
AMBER = (0xFF, 0xB5, 0x47, 0xFF)
# Rustylight's chevron: (apex, feet), a vertical gradient between the two.
MOONLIGHT = ((0xEE, 0xF3, 0xFF, 0xFF), (0x7D, 0xA2, 0xFF, 0xFF))
TOP, BOTTOM = (0x1F, 0x24, 0x30), (0x0B, 0x0E, 0x13)
EDGE = (0x2A, 0x31, 0x40, 0xFF)
POINTS = [(4.0, 22.0), (15.0, 6.0), (26.0, 22.0)]
TRAY_SIZES = [16, 20, 24, 32, 40, 48, 64]
APP_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
MAC_SIZES = [16, 32, 64, 128, 256, 512, 1024]


def chevron(draw, scale, offset, stroke, fill=AMBER):
    """The path at `scale` pixels per unit, its top-left unit point at `offset`."""
    points = [(offset[0] + x * scale, offset[1] + y * scale) for x, y in POINTS]
    draw.line(points, fill=fill, width=round(stroke), joint="curve")
    radius = stroke / 2
    for x, y in (points[0], points[-1]):
        draw.ellipse((x - radius, y - radius, x + radius, y + radius), fill=fill)


def paint_chevron(image, scale, offset, stroke, paint):
    """The chevron on `image` in `paint`: one colour, or an (apex, feet) pair that
    runs from the apex point to the feet points and holds its ends beyond them."""
    if isinstance(paint[0], int):
        chevron(ImageDraw.Draw(image), scale, offset, stroke, paint)
        return
    mask = Image.new("L", image.size, 0)
    chevron(ImageDraw.Draw(mask), scale, offset, stroke, 255)
    apex, feet = (offset[1] + POINTS[1][1] * scale, offset[1] + POINTS[0][1] * scale)
    column = Image.new("RGBA", (1, image.size[1]))
    for y in range(image.size[1]):
        t = min(1.0, max(0.0, (y + 0.5 - apex) / (feet - apex)))
        column.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(*paint)))
    image.paste(column.resize(image.size, Image.NEAREST), (0, 0), mask)


def tray(size: int) -> Image.Image:
    sup = 16
    big = size * sup
    scale = big / 30.0
    image = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    stroke = max(3.0 * scale, 2.0 * sup)
    chevron(ImageDraw.Draw(image), scale, (0, 0), stroke)
    return image.reduce(sup)


def tile(size: int, box, radius, shadow=False, paint=AMBER) -> Image.Image:
    """The chevron in `paint` on a graphite tile in `box` (pixels of a size×size canvas)."""
    sup = 4 if size >= 256 else 16
    big = size * sup
    left, top, right, bottom = (v * sup for v in box)
    width = right - left
    image = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    mask = Image.new("L", (big, big), 0)
    ImageDraw.Draw(mask).rounded_rectangle((left, top, right - 1, bottom - 1), radius * sup, fill=255)
    if shadow:
        blur = mask.filter(ImageFilter.GaussianBlur(big * 0.012))
        offset = ImageChops.offset(blur, 0, round(big * 0.012))
        image.paste((0, 0, 0, 0), (0, 0), mask)
        image.putalpha(offset.point(lambda a: a * 0.45))
    gradient = Image.new("RGBA", (1, 256))
    for y in range(256):
        t = y / 255
        gradient.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(TOP, BOTTOM)) + (255,))
    fill = gradient.resize((round(width), round(bottom - top)))
    plate = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    plate.paste(fill, (round(left), round(top)))
    image.paste(plate, (0, 0), mask)
    draw = ImageDraw.Draw(image)
    if size >= 32:
        edge = max(1, round(width / 160))
        draw.rounded_rectangle((left, top, right - 1, bottom - 1), radius * sup, outline=EDGE, width=edge)
    # The chevron spans 58% of the tile, a 3.6-unit stroke, optically a little low.
    units = 22 + 3.6
    scale = 0.58 * width / units
    stroke = max(3.6 * scale, 2.0 * sup)
    span_x, span_y = 22 * scale, 16 * scale
    cx, cy = left + width / 2, top + (bottom - top) / 2 + 0.03 * width
    paint_chevron(image, scale, (cx - span_x / 2 - 4 * scale, cy - span_y / 2 - 6 * scale), stroke, paint)
    return image.reduce(sup)


def app_icon(size: int, paint=AMBER) -> Image.Image:
    margin = 0 if size <= 24 else size * 0.03
    radius = (size - 2 * margin) * (0.16 if size <= 24 else 0.2)
    return tile(size, (margin, margin, size - margin, size - margin), radius, paint=paint)


def splash(paint, size=(1920, 1080), plate=240) -> Image.Image:
    """The full tile centred on the panel's graphite, as webOS shows it while the app starts."""
    image = Image.new("RGBA", size, BOTTOM + (255,))
    mark = tile(plate, (0, 0, plate, plate), plate * 0.2, paint=paint)
    image.alpha_composite(mark, ((size[0] - plate) // 2, (size[1] - plate) // 2))
    return image.convert("RGB")


def mac_icon(size: int, paint=AMBER) -> Image.Image:
    # Apple's grid: an 824-unit tile in a 1024 canvas, 185-unit corners.
    unit = size / 1024
    return tile(size, (100 * unit, 100 * unit, 924 * unit, 924 * unit), 185 * unit, shadow=size >= 64, paint=paint)


def save_ico(path: Path, images):
    images[-1].save(path, format="ICO", sizes=[im.size for im in images], append_images=images[:-1])


# ICNS element types and the pixel size each holds. Pillow's writer leaves out icp4 and
# icp5, the 16 and 32 point images at 1x, which iconutil and Finder expect.
ICNS_TYPES = [
    (b"icp4", 16), (b"icp5", 32), (b"ic11", 32), (b"ic12", 64), (b"ic07", 128),
    (b"ic13", 256), (b"ic08", 256), (b"ic14", 512), (b"ic09", 512), (b"ic10", 1024),
]


def save_icns(path: Path, images):
    """Write every element as PNG, each from the image drawn at its own size, behind a
    table of contents as iconutil writes it."""
    by_size = {im.size[0]: im for im in images}
    toc, elements = b"", b""
    for kind, size in ICNS_TYPES:
        data = io.BytesIO()
        by_size[size].save(data, format="PNG", optimize=True)
        header = kind + struct.pack(">I", 8 + len(data.getvalue()))
        toc += header
        elements += header + data.getvalue()
    elements = b"TOC " + struct.pack(">I", 8 + len(toc)) + toc + elements
    path.write_bytes(b"icns" + struct.pack(">I", 8 + len(elements)) + elements)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--rustylight", type=Path, help="Rustylight checkout to write its icons into")
    args = parser.parse_args()
    written = []
    path = ROOT / "src/platform/windows/native/rustyshine-tray.ico"
    save_ico(path, [tray(s) for s in TRAY_SIZES])
    written.append(path)
    path = ROOT / "src/platform/macos/rustyshine_tray.png"
    tray(36).save(path, format="PNG", optimize=True)
    written.append(path)
    path = ROOT / "src/platform/windows/native/rustyshine.ico"
    save_ico(path, [app_icon(s) for s in APP_SIZES])
    written.append(path)
    if args.rustylight:
        path = args.rustylight / "clients/desktop/packaging/windows/rustylight.ico"
        save_ico(path, [app_icon(s, MOONLIGHT) for s in APP_SIZES])
        written.append(path)
        path = args.rustylight / "clients/desktop/packaging/macos/Rustylight.icns"
        save_icns(path, [mac_icon(s, MOONLIGHT) for s in MAC_SIZES])
        written.append(path)
        webos = args.rustylight / "clients/webos/packaging"
        for name, size in (("icon.png", 80), ("icon_large.png", 130)):
            app_icon(size, MOONLIGHT).save(webos / name, format="PNG", optimize=True)
            written.append(webos / name)
        splash(MOONLIGHT).save(webos / "splash.png", format="PNG", optimize=True)
        written.append(webos / "splash.png")
    for path in written:
        print(f"{path}: {path.stat().st_size} bytes")


if __name__ == "__main__":
    main()
