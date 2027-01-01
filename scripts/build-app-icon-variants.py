import io
import re
import base64
import struct
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
MASTERS = ROOT / "assets/icons/master"
APP_ICONS = ROOT / "src-app/assets/icons"
VARIANTS = ("aurora", "eclipse", "nova")
BITMAP_SIZES = (16, 24, 32, 40, 48, 64, 96, 128)
PREVIEW_SIZES = (40, 64, 96, 128)
ICO_SIZES = (16, 24, 32, 48, 64, 128, 256)
MACOS_SIZE = 512
LINUX_SIZES = (16, 32, 48, 128, 256, 512)
LINUX_BODY_EIGHTHS = 7
TILE_BOX = (100, 100, 924, 924)
SHADOW_ALPHA = 80
RUNTIME_SIZE = 128
RUNTIME_BODY = 106
ABOUT_SIZE = 512
ABOUT_BODY = 408
TITLE_BAR_SIZE = 96


def load(path):
    return Image.open(path).convert("RGBA")


def resize(image, side):
    premultiplied = image.convert("RGBa")
    return premultiplied.resize((side, side), Image.Resampling.LANCZOS).convert("RGBA")


def centered(image, body, side):
    canvas = Image.new("RGBA", (side, side))
    inset = (side - body) // 2
    canvas.paste(resize(image, body), (inset, inset))
    return canvas


def tile_without_shadow(master):
    tile = master.crop(TILE_BOX)
    span = 255 - SHADOW_ALPHA
    alpha = tile.getchannel("A").point(
        lambda value: max(0, round((value - SHADOW_ALPHA) * 255 / span))
    )
    tile.putalpha(alpha)
    return tile


def png_bytes(image):
    out = io.BytesIO()
    image.save(out, "PNG", optimize=True)
    return out.getvalue()


def dib_bytes(image):
    side = image.width
    header = struct.pack("<IiiHHIIiiII", 40, side, side * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    flipped = image.transpose(Image.Transpose.FLIP_TOP_BOTTOM)
    mask = bytes((side + 31) // 32 * 4 * side)
    return header + flipped.tobytes("raw", "BGRA") + mask


def ico_bytes(master):
    payloads = []
    for size in ICO_SIZES:
        image = resize(master, size)
        payloads.append(png_bytes(image) if size == 256 else dib_bytes(image))
    offset = 6 + 16 * len(payloads)
    directory = struct.pack("<HHH", 0, 1, len(payloads))
    for size, payload in zip(ICO_SIZES, payloads):
        directory += struct.pack(
            "<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(payload), offset
        )
        offset += len(payload)
    return directory + b"".join(payloads)


def replace_embedded_png(path, image):
    encoded = base64.b64encode(png_bytes(image)).decode("ascii")
    source = path.read_bytes().decode("utf-8")
    updated, count = re.subn(
        r"(base64,)[A-Za-z0-9+/=]+", lambda match: match.group(1) + encoded, source
    )
    if count != 1:
        raise SystemExit(f"expected one embedded image in {path}, found {count}")
    path.write_bytes(updated.encode("utf-8"))


def main():
    out = APP_ICONS / "app"
    windows = load(MASTERS / "paneflow-icon-windows-1024.png")
    portable = load(MASTERS / "paneflow-icon-1024.png")
    for size in PREVIEW_SIZES:
        (out / f"default-{size}.png").write_bytes(png_bytes(resize(windows, size)))
    (ROOT / "assets/PaneFlow.ico").write_bytes(ico_bytes(windows))
    runtime = centered(portable, RUNTIME_BODY, RUNTIME_SIZE)
    (APP_ICONS / "paneflow.png").write_bytes(png_bytes(runtime))
    replace_embedded_png(
        APP_ICONS / "paneflow-app-icon-large.svg",
        centered(portable, ABOUT_BODY, ABOUT_SIZE),
    )
    replace_embedded_png(
        APP_ICONS / "paneflow-app-icon.svg", resize(portable, TITLE_BAR_SIZE)
    )
    for name in VARIANTS:
        master = load(MASTERS / f"skins/{name}-1024.png")
        tile = tile_without_shadow(master)
        for size in BITMAP_SIZES:
            (out / f"{name}-{size}.png").write_bytes(png_bytes(resize(tile, size)))
        (out / f"{name}-macos-{MACOS_SIZE}.png").write_bytes(
            png_bytes(resize(master, MACOS_SIZE))
        )
        for size in LINUX_SIZES:
            body = size * LINUX_BODY_EIGHTHS // 8
            (out / f"{name}-linux-{size}.png").write_bytes(
                png_bytes(centered(tile, body, size))
            )


if __name__ == "__main__":
    main()
