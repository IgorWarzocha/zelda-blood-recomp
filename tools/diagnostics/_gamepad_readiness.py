"""Separate input-clock evidence from the controls and images it accompanies."""

from collections import defaultdict
from dataclasses import dataclass
from decimal import Decimal, InvalidOperation
import json
from pathlib import Path
import re


PRESENT = re.compile(r"present\.counter: frames=(\d+) last_present_ns=(\d+)")
BRIDGE = re.compile(r"present\.clock_bridge: private_ns=(\d+) monotonic_before_ns=(\d+)")
TITLE_START = "video: movie lifecycle source=1 state=Active"
TITLE_STOP = "video: movie lifecycle source=1 state=Stopped"
STICK_NAMES = ("LSTICK", "RSTICK")


@dataclass(frozen=True)
class LogicalSample:
    clock: str
    at: Decimal
    control: str
    values: tuple[int, ...]


def logical_samples(path):
    samples = []
    try:
        with path.open() as file:
            for number, line in enumerate(file, 1):
                if not line.endswith("\n"):  # a recording may be in mid-write
                    break
                data = line.partition("#")[0].split()
                if not data:
                    continue
                try:
                    timecode, control, *args, hold = data
                    world = timecode.startswith("@")
                    stamp = Decimal(timecode.removeprefix("@"))
                    duration = Decimal(hold)
                    values = tuple(map(int, args))
                    if (not stamp.is_finite() or not duration.is_finite() or stamp < 0 or duration <= 0
                            or (not world and (stamp % 1 or duration % 1))
                            or len(values) != (2 if control in STICK_NAMES else 0)):
                        raise ValueError("invalid input record fields")
                except (InvalidOperation, ValueError) as error:
                    raise ValueError(f"{path}:{number}: invalid logical input sample") from error
                samples.append(LogicalSample("world-ms" if world else "tick", stamp, control, values))
    except FileNotFoundError:
        pass
    return samples


def clock_summary(samples):
    lanes = defaultdict(list)
    for sample in samples:
        lanes[sample.clock].append(sample.at)
    # Rows are emitted on release or a changed axis; row order is not order of
    # start times across different controls. A default hold of 1 proves nothing.
    return {name: dict(samples=len(stamps), first=str(min(stamps)), last=str(max(stamps)),
                       advances=min(stamps) < max(stamps)) for name, stamps in lanes.items()}


def present_anchor(log):
    bridge = BRIDGE.search(log)
    first = next(((int(f), int(t)) for f, t in PRESENT.findall(log) if int(f) and int(t)), None)
    if bridge and first:
        return (int(bridge[2]) - int(bridge[1]) + first[1]) / 1e9
    return None


def bind_source(run, take_id):
    log = (run / "game.err").read_text(errors="replace")
    marker = re.findall(r"^input: recording to (.+)$", log, re.MULTILINE)
    if len(marker) != 1 or Path(marker[0]).parts[-3:] != ("gamepad-routes", take_id, "guest-input.txt"):
        raise ValueError("source game log is not bound to the recording ID")
    return log


def read_jsonl(path):
    with path.open() as file:
        return [json.loads(line) for line in file if line.endswith("\n")]


def gameplay_progress(run, log):
    """Observe a rendered post-load return and genuine advancing device presents."""
    title = log.find(TITLE_START)
    stopped = log.find(TITLE_STOP, title + len(TITLE_START)) if title >= 0 else -1
    if stopped < 0:
        return None
    final = [(int(f), int(t)) for f, t in PRESENT.findall(log, stopped) if int(f) and int(t)]
    if len(final) < 2 or final[-1][0] <= final[0][0] or final[-1][1] <= final[0][1]:
        return None
    try:
        rows = read_jsonl(run / "visual-samples.jsonl")
    except FileNotFoundError:
        return None
    loading = next((i for i, row in enumerate(rows) if row.get("loading_indicator")), None)
    settled = next((row for row in rows[loading + 1:] if row.get("classification") == "nonblank"), None
                   ) if loading is not None else None
    if settled is None or rows[-1].get("classification") != "nonblank":
        return None
    return dict(first_present_frame=final[0][0], last_present_frame=final[-1][0],
                visual_return=settled["image"], visual_return_elapsed=settled["elapsed"])


class RecorderClock:
    """Sample the clock only after a live post-load witness and new pad releases."""

    def __init__(self, path):
        self.path = path
        self.start = None
        self.pending = None
        self.verdict = dict(status="unverified", reason="no advancing post-load gameplay with new input observed")

    def observe(self, run, releases):
        if self.verdict["status"] in ("stalled", "missing"):
            return
        progress = gameplay_progress(run, (run / "game.err").read_text(errors="replace"))
        if progress is None:
            return
        records = logical_samples(self.path)
        frame = progress["last_present_frame"]
        if self.start is None:
            self.start = len(records), releases, frame
            return
        count, old_releases, old_frame = self.start
        if releases < old_releases + 2 or frame < old_frame + 8:
            return
        clocks = clock_summary(records[count:])
        note = dict(gameplay=progress, input_releases=releases - old_releases, clocks=clocks)
        if any(lane["advances"] for lane in clocks.values()):
            self.verdict = dict(status="advancing", **note)
            self.start = len(records), releases, frame
            self.pending = None
        elif len(records) >= count + 4:
            if self.pending is None:
                self.pending = len(records), releases, frame
            elif (len(records) > self.pending[0] and releases > self.pending[1]
                  and frame >= self.pending[2] + 8):
                self.verdict = dict(status="stalled", reason="logical sample start times did not advance", **note)
        elif releases >= old_releases + 4 and not clocks:
            self.verdict = dict(status="missing", reason="real pad releases produced no logical samples", **note)
