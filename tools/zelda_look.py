"""One contact sheet so a visual regression is visible in a single image read."""
from __future__ import annotations

from pathlib import Path
import re

from PIL import Image, ImageChops, ImageDraw, ImageStat

ROOT = Path(__file__).resolve().parents[1]
REFERENCES = ROOT / "build/references"
TILE = (640, 360)


def latest_screenshot(run: Path):
    shots = sorted(run.glob("window-*.webp"), key=lambda p: int(re.search(r"(\d+)", p.stem)[1]))
    return shots[-1] if shots else None


def stats(image):
    """Luma, RMS contrast and saturation: fog and LOD loss move these together."""
    luma = ImageStat.Stat(image.convert("L"))
    saturation = ImageStat.Stat(image.convert("HSV").getchannel("S"))
    return dict(luma=luma.mean[0], contrast=luma.stddev[0], saturation=saturation.mean[0])


def tile(image, label):
    canvas = Image.new("RGB", (TILE[0], TILE[1] + 22), "black")
    fitted = image.copy()
    fitted.thumbnail(TILE)
    canvas.paste(fitted, ((TILE[0] - fitted.width) // 2, 22))
    ImageDraw.Draw(canvas).text((6, 4), label, fill="white")
    return canvas


def sheet(candidate: Path, base: Path | None):
    shots = [("candidate", candidate, latest_screenshot(candidate))]
    if base is not None:
        shots.append(("baseline", base, latest_screenshot(base)))
    tiles, report = [], []
    images = {}
    for label, run, path in shots:
        if path is None:
            report.append(f"{label}: no screenshot in {run.name}")
            continue
        image = Image.open(path).convert("RGB")
        images[label] = image
        values = stats(image)
        report.append(f"{label:9s} {run.name}/{path.name}: luma {values['luma']:.1f} contrast {values['contrast']:.1f}"
                      f" saturation {values['saturation']:.1f}")
        tiles.append(tile(image, f"{label}: {run.name} {path.name}"))
    if "candidate" in images and "baseline" in images:
        a, b = images["baseline"], images["candidate"].resize(images["baseline"].size)
        diff = ImageStat.Stat(ImageChops.difference(a, b).convert("L")).mean[0]
        report.append(f"mean abs pixel difference candidate vs baseline: {diff:.1f}/255"
                      " (camera timing differs slightly between runs; large values or stat shifts deserve a look)")
    references = sorted(REFERENCES.glob("*.jpg"))[:3]
    for path in references:
        tiles.append(tile(Image.open(path).convert("RGB"), f"Switch 2 reference: {path.stem}"))
    if not tiles:
        raise SystemExit("nothing to show")
    columns = 2
    rows = (len(tiles) + columns - 1) // columns
    out = Image.new("RGB", (TILE[0] * columns, (TILE[1] + 22) * rows), "black")
    for index, image in enumerate(tiles):
        out.paste(image, ((index % columns) * TILE[0], (index // columns) * (TILE[1] + 22)))
    path = candidate / "look.webp"
    out.save(path, "WEBP", quality=82)
    return path, report
