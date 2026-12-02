"""Separate input-clock evidence from the controls and images it accompanies."""

from collections import defaultdict
from dataclasses import dataclass
from decimal import Decimal, InvalidOperation
import json
from pathlib import Path
import re

from ._gamepad_delivery import PAYLOAD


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
    publications = re.findall(r"^npad: recording publications to (.+)$", log, re.MULTILINE)
    if publications:
        if len(publications) != 1 or Path(publications[0]).parts[-3:] != (
                "gamepad-routes", take_id, NPAD_FILENAME):
            raise ValueError("source publication log is not bound to the recording ID")
        return log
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


NPAD_FILENAME = "npad-publication.tsv"
NPAD_V2_HEADER = "# zelda-npad-publication-v2 counter_hz=31250000\n"
NPAD_V2_COLUMNS = ("ordinal\tguest_counter\toperation\tselected_id\trequested\treturned\tstatus\tpayload"
                   "\tmonotonic_before_ns\tmonotonic_after_ns\n")


class PublicationClock:
    """Validate the actual successful guest writes as the trace grows."""

    def __init__(self, path):
        self.path = path
        self.offset = self.ordinal = self.sampling = self.last_after = 0
        self.first_tick = self.last_tick = self.epoch = self.controller = None
        self.active = self.non_neutral = 0
        self.failure = None

    def observe(self, *, finished=False):
        if self.failure is not None:
            return
        if not self.path.exists():
            if finished:
                self.failure = "host did not open a guest publication trace"
            return
        try:
            with self.path.open("rb") as file:
                file.seek(self.offset)
                if not self.offset:
                    header, columns = file.readline(), file.readline()
                    if not finished and (not header.endswith(b"\n") or not columns.endswith(b"\n")):
                        return
                    if (header, columns) != (NPAD_V2_HEADER.encode(), NPAD_V2_COLUMNS.encode()):
                        raise ValueError("guest publication format lacks the required v2 clock relation; rebuild host")
                    self.offset = file.tell()
                for line in file:
                    if not line.endswith(b"\n"):
                        if finished:
                            raise ValueError("truncated guest publication row")
                        return
                    self.row(line.decode().strip().split("\t"))
                    self.offset += len(line)
        except (OSError, ValueError) as error:
            self.failure = str(error)

    def row(self, fields):
        ordinal, counter, operation, selected, requested, returned, status, payload, before, after = fields
        ordinal, before, after = int(ordinal), int(before), int(after)
        if ordinal != self.ordinal + 1 or not 0 < before <= after or before < self.last_after:
            raise ValueError("guest publication sequence or host monotonic clock reversed or lost rows")
        if status != "ok":
            raise ValueError(f"guest publication {ordinal}: {status}")
        self.ordinal, self.last_after = ordinal, after
        if counter != "-":
            tick = int(counter)
            if tick < 0 or (self.last_tick is not None and tick < self.last_tick):
                raise ValueError("guest hardware counter went backwards")
            if self.first_tick is None:
                self.first_tick = tick
            self.last_tick = tick
            # 31.25 MHz: floor(elapsed_ns / 32). Each observed pair bounds
            # the same counter epoch, allowing 31 ns of tick quantization.
            low, high = before - tick * 32 - 31, after - tick * 32
            if self.epoch is not None:
                low, high = max(low, self.epoch[0]), min(high, self.epoch[1])
            if low > high:
                raise ValueError("guest counter does not correlate with CLOCK_MONOTONIC")
            self.epoch = (low, high)
        elif self.last_tick is not None:
            raise ValueError("guest counter disappeared after initialization")
        if returned == "0" and payload == "-" and int(requested) <= 0:
            return
        if returned != "1" or int(requested) <= 0:
            raise ValueError("invalid guest publication returned count")
        if len(payload) != PAYLOAD.size * 2:
            raise ValueError("invalid guest publication payload length")
        sampling, buttons, lx, ly, rx, ry, attr = PAYLOAD.unpack(bytes.fromhex(payload))
        if sampling <= self.sampling:
            raise ValueError("guest sampling number did not advance")
        self.sampling = sampling
        if attr & 1:
            controller = (operation, int(selected))
            if controller not in (("FullKey", 0), ("Handheld", 32)):
                raise ValueError(f"unexpected selected controller: {controller}")
            if self.controller is not None and controller != self.controller:
                raise ValueError("selected controller changed during recording")
            self.controller = controller
            if counter != "-":
                self.active += 1
                self.non_neutral += bool(buttons or lx or ly or rx or ry)

    @property
    def ready(self):
        return (self.failure is None and self.active > 1 and self.last_tick is not None
                and self.last_tick > self.first_tick)

    def report(self):
        status = ("failed" if self.failure else "verified" if self.ready and self.non_neutral
                  else "no-published-controls" if self.ready else "unverified")
        return dict(status=status, reason=self.failure, publications=self.ordinal, controller=self.controller,
                    active_with_counter=self.active, non_neutral_with_counter=self.non_neutral,
                    first_counter=self.first_tick, last_counter=self.last_tick, counter_hz=31_250_000,
                    counter_epoch_monotonic_ns_bounds=self.epoch,
                    meaning="Guest hardware counter and published state order, not game simulation time.")


def source_publication(take, run=None):
    path = take / NPAD_FILENAME
    if not path.is_file():
        return dict(status="legacy", reason="this take did not record guest publication or its clock relation")
    with path.open() as trace:
        if trace.readline().startswith("# zelda-npad-publication-v1 "):
            return dict(status="legacy", reason="guest publications were recorded without a host-clock relation")
    if run is not None and Path((take / "owned-run.txt").read_text().strip()) != run:
        raise ValueError("source publication trace does not belong to the supplied run")
    clock = PublicationClock(path)
    clock.observe(finished=True)
    if run is not None and "ZELDA_NPAD_PUBLICATION: capture stopped:" in (
            run / "game.err").read_text(errors="replace"):
        clock.failure = "host reported a guest publication capture I/O failure"
    return clock.report()
