"""Align an existing gamepad take with its pause images; never launches the game."""

import argparse
import json
import math
from pathlib import Path
from statistics import median

from diagnostics._gamepad_route import ABS, DEFAULT_PAUSE_SECONDS, RIGHT_STICK, raw_pauses


def pause_receipts(take, legacy_seconds):
    rows = [json.loads(line) for line in (take / "pauses.jsonl").read_text().splitlines()]
    if not rows:
        raise ValueError("no pause receipts")
    previous = 0
    for index, row in enumerate(rows, 1):
        if row["pause"] != index:
            raise ValueError("pause receipts are not in contiguous order from 1")
        detected, finished = (row[name] for name in ("detected_monotonic_ns", "finished_monotonic_ns"))
        if not previous < detected <= finished:
            raise ValueError(f"pause {index}: invalid monotonic capture interval")
        previous = finished
        if "image" in row and row["image"] != f"pause-{index:03}.png":
            raise ValueError(f"pause {index}: unexpected image name: {row['image']!r}")
    seconds = rows[0].get("pause_seconds", legacy_seconds)
    if not math.isfinite(seconds) or seconds <= 0 or any(
        row.get("pause_seconds", legacy_seconds) != seconds for row in rows
    ):
        raise ValueError("invalid or inconsistent pause duration in receipts")
    return rows, seconds


def align(take, rows, seconds, limit_ms):
    pauses, trailing = raw_pauses(take / "xbox.evemu", seconds)
    trailing_match = len(rows) == len(pauses) + 1 and len(pauses) >= 2 and trailing is not None
    if not trailing_match and len(pauses) != len(rows):
        raise ValueError(f"{len(pauses)} observed raw pauses vs {len(rows)} receipts; alignment unverified")
    offsets = [
        row["detected_monotonic_ns"] / 1e9 - pause.due for row, pause in zip(rows, pauses)
    ]
    origin = median(offsets)
    if trailing_match:
        offsets.append(rows[-1]["detected_monotonic_ns"] / 1e9 - trailing.due)
        pauses.append(trailing)
    errors = [(offset - origin) * 1000 for offset in offsets]
    if max(map(abs, errors)) > limit_ms:
        raise ValueError(f"ordered alignment exceeds ±{limit_ms:g} ms: "
                         + ", ".join(f"{error:+.2f}" for error in errors))
    return pauses, origin, errors, trailing_match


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
    parser.add_argument("take", type=Path, help="take directory containing xbox.evemu and pauses.jsonl")
    parser.add_argument("--pause-seconds", type=float, default=DEFAULT_PAUSE_SECONDS,
                        help="threshold for older takes without pause_seconds in their receipts (default: %(default)s)")
    parser.add_argument("--max-error-ms", type=float, default=50,
                        help="maximum deviation from fitted monotonic offset (default: %(default)s)")
    parser.add_argument("--contact-sheet", action="store_true", help="write review-contact-sheet.jpg in the take")
    args = parser.parse_args()
    if not 0 < args.max_error_ms < float("inf"):
        parser.error("--max-error-ms must be positive and finite")
    try:
        rows, seconds = pause_receipts(args.take, args.pause_seconds)
        pauses, origin, errors, trailing = align(args.take, rows, seconds, args.max_error_ms)
        print(f"Neutral threshold {seconds:g} s; fitted raw→monotonic offset {origin:.9f} s")
        if len(rows) == 1:
            print("Only one marker: offset cannot be independently checked.")
        print("Raw controller time only, not guest time or presentation time; initial keys assumed released.")
        print("Control summaries cover the interval between raw pause deadlines, not between presented frames.")
        print("Pause  Neutral raw  Due raw      Fit delta  Capture ms  Image / capture error")
        missing = False
        for index, (row, pause, error) in enumerate(zip(rows, pauses, errors)):
            image = row.get("image")
            if image is None or not (args.take / image).is_file():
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
            path = args.take / "review-contact-sheet.jpg"
            contact_sheet(rows, args.take, path)
            print(f"Contact sheet: {path}")
        return 2 if missing else 0
    except (OSError, TypeError, ValueError, KeyError, ImportError) as error:
        parser.exit(2, f"{parser.prog}: {error}\n")


if __name__ == "__main__":
    raise SystemExit(main())
