#!/usr/bin/env python3
"""Bake the licensed Roboto HUD glyphs; Pillow is a maintainer-only dependency."""
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

assets = Path(__file__).resolve().parents[1] / "assets" / "hud"
for size in (18, 20, 26, 32):
    font = ImageFont.truetype(str(assets / "Roboto-Medium.ttf"), size)
    advances, pixels = bytearray(), bytearray()
    for code in range(32, 127):
        glyph = chr(code)
        advances.append(round(font.getlength(glyph)))
        image = Image.new("L", (size + 4, size + 8))
        ImageDraw.Draw(image).text((1, 0), glyph, font=font, fill=255)
        pixels.extend(image.tobytes())
    (assets / f"roboto-{size}.alpha").write_bytes(advances + pixels)
