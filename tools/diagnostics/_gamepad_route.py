"""Input semantics shared by the recorder and offline evemu review."""

from dataclasses import dataclass
import json
from math import isfinite
from pathlib import Path
from statistics import median


SYN, KEY, ABS = 0, 1, 3
RIGHT_STICK = frozenset({(ABS, 3), (ABS, 4)})
DEFAULT_PAUSE_SECONDS = 5
CANONICAL_ROUTE = Path(__file__).resolve().parent / "routes" / "kokiri-forest"


def route_metadata(take):
    path = take / "route.json"
    return json.loads(path.read_text()) if path.is_file() else {}


class Pauses:
    def __init__(self, seconds):
        self.seconds = seconds
        self.held = set()
        self.due = None
        self.neutral_since = None

    def event(self, now, kind, code, active):
        key = (kind, code)
        if active:
            self.held.add(key)
            self.due = None
        elif key in self.held:
            self.held.remove(key)
            if not self.held:
                self.neutral_since = now
                self.due = now + self.seconds

    def fire(self, now):
        if self.due is None or now < self.due:
            return False
        self.due = None  # Rearm only on the next real controller action.
        return True


def axis_active(code, value, info):
    if code in (0, 1, 3, 4):  # sticks: ignore centre drift
        mid = (info.min + info.max) / 2
        return abs(value - mid) > max(info.flat, (info.max - info.min) / 16)
    if code in (2, 5):  # triggers
        return value - info.min > max(info.flat, (info.max - info.min) / 20)
    if code in (16, 17):  # hat
        return value != 0
    return False


@dataclass(frozen=True)
class Axis:
    min: int
    max: int
    flat: int


@dataclass(frozen=True)
class NeutralPause:
    start: float
    due: float
    controls_since_previous: frozenset[tuple[int, int]]


def read_evemu(path: Path):
    """Read evemu-record text. The ABS header carries initial values, but keys do not."""
    axes, initial_axes = {}, {}
    in_abs_header = False
    current_axis = None
    previous = None
    events = []
    with path.open() as lines:
        for number, line in enumerate(lines, 1):
            fields = line.partition("#")[0].split()
            if previous is None:
                comment = line.split()
                if comment[:3] == ["#", "Event", "type"]:
                    in_abs_header = comment[3] == str(ABS)
                    current_axis = None
                elif in_abs_header and comment[:3] == ["#", "Event", "code"]:
                    current_axis = int(comment[3])
                elif comment[:2] == ["#", "Value"] and current_axis is not None:
                    initial_axes[current_axis] = int(comment[2])
            if fields[:1] == ["A:"]:
                code, low, high, _, flat, _ = fields[1:]
                axes[int(code, 16)] = Axis(int(low), int(high), int(flat))
            if fields[:1] != ["E:"]:
                continue
            stamp, kind, code, value = fields[1:]
            stamp, kind, code, value = float(stamp), int(kind, 16), int(code, 16), int(value)
            if not isfinite(stamp) or stamp < 0:
                raise ValueError(f"{path}:{number}: invalid evemu time")
            if previous is None:
                for axis in axes:
                    if axis not in initial_axes:
                        raise ValueError(f"{path}:{number}: evemu header lacks initial ABS value for {axis}")
            elif stamp < previous:
                raise ValueError(f"{path}:{number}: evemu time went backwards")
            if (kind, code) == (SYN, 3):  # SYN_DROPPED
                raise ValueError(f"{path}:{number}: controller events were dropped")
            if kind == ABS and code not in axes:
                raise ValueError(f"{path}:{number}: no axis descriptor for {code}")
            previous = stamp
            events.append((stamp, kind, code, value))
    if previous is None:
        raise ValueError(f"{path}: no evemu events")
    return axes, initial_axes, events


def raw_pauses(path: Path, seconds: float):
    pauses = Pauses(seconds)
    results, controls = [], set()
    axes, initial_axes, events = read_evemu(path)
    for axis, info in axes.items():
        pauses.event(events[0][0], ABS, axis, axis_active(axis, initial_axes[axis], info))
    for stamp, kind, code, value in events:
        # The recorder drains ready pad events before checking for a pause.
        if pauses.due is not None and pauses.due < stamp:
            due = pauses.due
            pauses.fire(stamp)
            results.append(NeutralPause(pauses.neutral_since, due, frozenset(controls)))
            controls.clear()
        if kind == KEY:
            active = value != 0
        elif kind == ABS:
            active = axis_active(code, value, axes[code])
        else:
            continue
        if active:
            controls.add((kind, code))
        pauses.event(stamp, kind, code, active)
    # A final release without later raw events needs the pause receipt and a
    # fit established by earlier pauses to corroborate its deadline.
    trailing = None
    if pauses.due is not None:
        trailing = NeutralPause(pauses.neutral_since, pauses.due, frozenset(controls))
    return results, trailing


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
    if not isfinite(seconds) or seconds <= 0 or any(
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
