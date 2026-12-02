"""Conservative visual checkpoint verdicts for the recorded Forest route.

The reference is an actual private screenshot, not a derived scene template.
Gameplay cannot be automatically accepted: changed rendering can resemble
camera drift, and a similar image does not establish character or location.
"""

from pathlib import Path

from PIL import Image, ImageChops, ImageStat

from run_visual import pixels


def _difference(a, b, box):
    def crop(image):
        w, h = image.size
        rect = tuple(round(value * size) for value, size in zip(box, (w, h, w, h)))
        return image.crop(rect).resize((256, 144), Image.Resampling.LANCZOS)

    return sum(ImageStat.Stat(ImageChops.difference(crop(a), crop(b))).mean) / 3


def compare_checkpoint(number, expected, observed):
    """Return pass, fail, or an ambiguous image for manual review."""
    expected, observed = Path(expected), Path(observed)
    result = dict(checkpoint=number, expected=str(expected), observed=str(observed))
    with Image.open(expected) as original, Image.open(observed) as candidate:
        a, b = original.convert("RGB"), candidate.convert("RGB")
        if a.size != b.size:
            return dict(result, status="ambiguous", reason="image dimensions differ")
        ref, got = pixels(a), pixels(b)
        if ref["loading_indicator"]:
            if got["loading_indicator"]:
                return dict(result, status="pass", reason="both show the recorded loading landmark")
            return dict(result, status="fail", reason="expected loading landmark is absent")
        if got["loading_indicator"]:
            return dict(result, status="fail", reason="loading instead of the recorded landmark")
        if got["classification"] != "nonblank":
            return dict(result, status="fail", reason="expected a nonblank landmark")
        if number in (1, 2):
            # Selection outline and value-fill strips, not any text glyphs.
            # Both rows are included so a swapped selection cannot qualify.
            strips = ((.33, .44, .338, .61), (.544, .44, .552, .61),
                      (.34, .463, .54, .47), (.34, .542, .54, .548))
            deltas = [_difference(a, b, box) for box in strips]
            matched = max(deltas) < 5.0
            return dict(result, status="pass" if matched else "ambiguous",
                        reason="option selection geometry matches" if matched else
                        "option selection geometry differs", strip_rgb_deltas=deltas)
        return dict(result, status="ambiguous", reason="gameplay landmark needs operator comparison",
                    mean_rgb_delta=_difference(a, b, (0, .03, .82, .98)))
