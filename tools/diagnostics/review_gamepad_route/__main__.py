"""Align an existing gamepad take with its pause images; never launches the game."""

import argparse
import math
from pathlib import Path

from .._gamepad_route import ABS, CANONICAL_ROUTE, DEFAULT_PAUSE_SECONDS, RIGHT_STICK, align, pause_receipts, route_metadata


def contact_sheet(rows, take, path):
    from PIL import Image, ImageDraw

    width, height, label = 480, 270, 26
    columns = min(3, len(rows))
    sheet = Image.new("RGB", (width * columns, (height + label) * math.ceil(len(rows) / columns)))
    draw = ImageDraw.Draw(sheet)
    for i, row in enumerate(rows):
        x, y = i % columns * width, i // columns * (height + label)
        image = take / row["image"] if "image" in row else None
        caption = f"Pause {row['pause']:03}"
        if image is not None and image.is_file():
            with Image.open(image) as frame:
                frame.thumbnail((width, height))
                sheet.paste(frame, (x + (width - frame.width) // 2, y + (height - frame.height) // 2))
        else:
            caption += " (no image)"
        draw.text((x + 8, y + height + 5), caption, fill="white")
    with path.open("xb") as file:
        sheet.save(file, format="JPEG", quality=90)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("take", nargs="?", type=Path, default=CANONICAL_ROUTE,
                        help="take containing xbox.evemu and pauses.jsonl (default: committed Kokiri Forest take)")
    parser.add_argument("--reference-images", type=Path, metavar="DIR", help="private directory with the pause PNGs")
    parser.add_argument("--pause-seconds", type=float, default=DEFAULT_PAUSE_SECONDS,
                        help="threshold for older takes without pause_seconds in their receipts (default: %(default)s)")
    parser.add_argument("--max-error-ms", type=float, default=50,
                        help="maximum deviation from fitted monotonic offset (default: %(default)s)")
    parser.add_argument("--contact-sheet", action="store_true", help="write review-contact-sheet.jpg beside the PNGs")
    args = parser.parse_args()
    if not 0 < args.max_error_ms < float("inf"):
        parser.error("--max-error-ms must be positive and finite")
    portable = args.take.resolve() == CANONICAL_ROUTE and args.reference_images is None
    if portable and args.contact_sheet:
        parser.error("--contact-sheet for the canonical route requires a separate --reference-images directory")
    references = args.reference_images or args.take
    try:
        rows, seconds = pause_receipts(args.take, route_metadata(args.take).get("pause_seconds", args.pause_seconds))
        pauses, origin, errors, trailing = align(args.take, rows, seconds, args.max_error_ms)
        print(f"Neutral threshold {seconds:g} s; fitted raw→monotonic offset {origin:.9f} s")
        if len(rows) == 1:
            print("Only one marker: offset cannot be independently checked.")
        print("Raw controller time only, not guest time or presentation time; initial keys assumed released.")
        print("Control summaries cover the interval between raw pause deadlines, not between presented frames.")
        if portable:
            print("Checking anchors only. Reference PNGs are private; no checkpoint images inspected.")
        print("Pause  Neutral raw  Due raw      Fit delta  Capture ms  Image / capture error")
        missing = False
        for index, (row, pause, error) in enumerate(zip(rows, pauses, errors)):
            image = row.get("image")
            if image is None or (not portable and not (references / image).is_file()):
                missing = True
                image = row.get("error", f"missing {image}" if image else "no image")
            capture_ms = (row["finished_monotonic_ns"] - row["detected_monotonic_ns"]) / 1e6
            note = " (trailing; deadline corroborated by receipt only)" if trailing and index == len(rows) - 1 else ""
            print(f"{row['pause']:03}    {pause.start:11.6f}  {pause.due:11.6f}  "
                  f"{error:+7.2f} ms  {capture_ms:10.1f}  {image}{note}")
            if index:
                controls = pause.controls_since_previous
                names = ", ".join(f"{'axis' if kind == ABS else 'key'} {code}" for kind, code in sorted(controls))
                camera = " (camera-only input)" if controls and controls <= RIGHT_STICK else ""
                print(f"       {index:03}→{index + 1:03} threshold-active controls: {names or 'none'}{camera}")
        if args.contact_sheet:
            path = references / "review-contact-sheet.jpg"
            contact_sheet(rows, references, path)
            print(f"Contact sheet: {path}")
        return 2 if missing else 0
    except (OSError, TypeError, ValueError, KeyError, ImportError) as error:
        parser.exit(2, f"{parser.prog}: {error}\n")


if __name__ == "__main__":
    raise SystemExit(main())
