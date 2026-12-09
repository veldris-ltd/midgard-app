#!/usr/bin/env python3
"""The Windows client's package and Store tiles, from the Apple apps' 1024-pixel icon
(clients/shells/apple/Apps/Icon/AppIcon-1024.png), so the Store, the Start menu and the
App Store show the same mark. [RF-CL-5] [DD-7]

    python clients/shells/desktop-tauri/packaging/make-assets.py [--check]

Writes packaging/Assets/: the square tiles straight from the icon, and the wide tile and
splash screen with the icon centred on its own background colour. --check compares
instead of writing, for CI. Needs Pillow.
"""
import io
import sys
from pathlib import Path

from PIL import Image

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
SOURCE = ROOT / "clients/shells/apple/Apps/Icon/AppIcon-1024.png"
OUT = HERE / "Assets"

# The icon's own background, sampled from its corner.
BACKGROUND = (6, 19, 22)

SQUARE = {
    "StoreLogo.png": 50,
    "Square44x44Logo.png": 44,
    "Square71x71Logo.png": 71,
    "Square150x150Logo.png": 150,
    "Square310x310Logo.png": 310,
}
# Wide tiles: (width, height), with the icon at this share of the height.
WIDE = {
    "Wide310x150Logo.png": ((310, 150), 0.9),
    "SplashScreen.png": ((620, 300), 0.8),
}


def feather(side: int) -> Image.Image:
    """An alpha mask, opaque in the middle, fading to clear over the outer fifth."""
    mask = Image.new("L", (side, side), 0)
    edge = max(1, side // 5)
    px = mask.load()
    for y in range(side):
        for x in range(side):
            d = min(x, y, side - 1 - x, side - 1 - y)
            px[x, y] = 255 if d >= edge else round(255 * d / edge)
    return mask


def render() -> dict[str, bytes]:
    icon = Image.open(SOURCE).convert("RGBA")
    out = {}
    for name, size in SQUARE.items():
        out[name] = icon.resize((size, size), Image.LANCZOS)
    for name, ((w, h), share) in WIDE.items():
        side = round(h * share)
        tile = Image.new("RGBA", (w, h), BACKGROUND + (255,))
        placed = icon.resize((side, side), Image.LANCZOS)
        # Feather the icon's square edge into the background, so no seam shows.
        placed.putalpha(feather(side))
        tile.alpha_composite(placed, ((w - side) // 2, (h - side) // 2))
        out[name] = tile
    encoded = {}
    for name, img in out.items():
        buf = io.BytesIO()
        # No timestamps or other metadata: the same icon gives the same bytes.
        img.save(buf, "PNG", optimize=True)
        encoded[name] = buf.getvalue()
    return encoded


def main() -> int:
    check = "--check" in sys.argv[1:]
    stale = []
    for name, data in render().items():
        path = OUT / name
        if check:
            if not path.exists() or path.read_bytes() != data:
                stale.append(name)
        else:
            OUT.mkdir(exist_ok=True)
            path.write_bytes(data)
    if stale:
        print(f"make-assets: stale: {', '.join(stale)}; run without --check", file=sys.stderr)
        return 1
    print("make-assets: " + ("up to date" if check else f"wrote {len(SQUARE) + len(WIDE)} tiles to {OUT}"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
