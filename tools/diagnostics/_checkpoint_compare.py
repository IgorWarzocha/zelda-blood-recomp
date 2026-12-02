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
    """Return pass, fail, or ambiguous; only pass permits automatic advancement."""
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
        if got["classification"] != "nonblank":
            return dict(result, status="fail", reason="expected a nonblank landmark")
        if number in (1, 2):
            # Include both option labels and the selection outline. The very
            # strict bound intentionally sends changed menus to manual review.
            delta = _difference(a, b, (.025, .14, .59, .56))
            return dict(result, status="pass" if delta < 1.0 else "ambiguous",
                        reason="option panel matches" if delta < 1.0 else "option panel differs",
                        mean_rgb_delta=delta)
        delta = _difference(a, b, (0, .03, .82, .98))
        return dict(result, status="fail" if delta >= 30 else "ambiguous",
                    reason="scene differs substantially" if delta >= 30 else
                    "gameplay landmark needs operator comparison", mean_rgb_delta=delta)
