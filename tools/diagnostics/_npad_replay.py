"""Replay observed control transitions by time, never by publication ordinal."""

from bisect import bisect_left, bisect_right
from contextlib import ExitStack
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import time

from PIL import Image

from ._checkpoint_compare import compare_checkpoint
from ._gamepad_readiness import (
    NPAD_FILENAME, NPAD_V2_COLUMNS, NPAD_V2_HEADER, PAYLOAD, PublicationClock, TITLE_STOP,
)
from ._gamepad_route import align, pause_receipts
from run_input_route import write_live_input
from run_visual import VisualGate, pixels
import run_gamescope


NEUTRAL = (0, 0, 0, 0, 0)
BUTTONS = "A B X Y LCLICK RCLICK L R ZL ZR PLUS MINUS LEFT UP RIGHT DOWN".split()


def parse(fields, clock):
    clock.row(fields)
    ordinal, tick, operation, selected, requested, returned, _, payload, before, after = fields
    if (operation, selected, requested, returned) != ("FullKey", "0", "16", "1") or tick == "-":
        raise ValueError(f"unexpected FullKey publication at {ordinal}: {fields[1:8]}")
    _, buttons, lx, ly, rx, ry, attr = PAYLOAD.unpack(bytes.fromhex(payload))
    if attr != 1 or buttons >> len(BUTTONS):
        raise ValueError(f"unexpected FullKey attributes/buttons at {ordinal}")
    return int(ordinal), int(tick), (buttons, lx, ly, rx, ry), int(before), int(after)


def columns(stream):
    # The live tailer uses tell()/seek() to leave an incomplete row pending.
    if (stream.readline(), stream.readline()) != (NPAD_V2_HEADER, NPAD_V2_COLUMNS):
        raise ValueError("timed replay needs the exact v2 publication format")


def controls_text(control):
    buttons, lx, ly, rx, ry = control
    names = [name for bit, name in enumerate(BUTTONS) if buttons & (1 << bit)]
    if lx or ly:
        names.append(f"LSTICK:{lx}:{ly}")
    if rx or ry:
        names.append(f"RSTICK:{rx}:{ry}")
    return " ".join(names)


@dataclass
class Plan:
    changes: list
    checkpoints: list
    legs: list
    source_first: tuple
    raw_alignment_ms: list


def plan(take, private):
    tape = take / NPAD_FILENAME
    if tape.read_bytes() != (private / NPAD_FILENAME).read_bytes():
        raise ValueError("canonical tape differs from original private publication")
    source = PublicationClock(tape)
    with tape.open() as stream:
        columns(stream)
        rows = [parse(line.rstrip("\n").split("\t"), source) for line in stream]
    if not source.ready or not source.non_neutral or rows[0][2] != NEUTRAL:
        raise ValueError("source did not start with an observed neutral FullKey publication")
    first = rows[0]
    origin = (first[3] + first[4]) // 2

    expected = json.loads((take / "pause-publications.json").read_text())
    original = json.loads((private / "pause-publications.json").read_text())
    physical, pause_secs = pause_receipts(private, 5)
    if not expected or expected != original or len(expected) != len(physical):
        raise ValueError("canonical pauses differ from original private pause receipts")
    # The original device independently corroborates neutral pauses; the
    # actual guest states/counter, not EVEMU or a fit, own replay timing.
    _, _, errors, _ = align(private, physical, pause_secs, 20)
    changes = []
    last = NEUTRAL
    for ordinal, tick, control, _, _ in rows:
        if control != last:
            changes.append(((tick - first[1]) * 32, ordinal, control))
            last = control
    stamps = [change[0] for change in changes]
    legs = []
    previous, last_ordinal = 0, 0
    for number, row in enumerate(expected, 1):
        name = f"pause-{number:03}.png"
        anchor = row["last_observation_before_pause"]
        ordinal = anchor["ordinal"]
        item = rows[ordinal - 1]
        detected = row["detected_monotonic_ns"]
        if (row["pause"] != number or row.get("image") != name or not (private / name).is_file()
                or not last_ordinal < ordinal < len(rows)
                or item != (ordinal, anchor["guest_counter"], NEUTRAL,
                            anchor["monotonic_before_ns"], anchor["monotonic_after_ns"])
                or not item[4] <= detected < rows[ordinal][4]):
            raise ValueError(f"checkpoint {number} does not have a verified neutral clock bracket")
        end = detected - origin
        cut = bisect_left(stamps, end)
        states = changes[previous:cut]
        if not states or states[0][2] == NEUTRAL or states[-1][2] != NEUTRAL:
            raise ValueError(f"checkpoint {number} does not partition a complete control leg")
        legs.append((end, states))
        previous, last_ordinal = cut, ordinal
    if previous != len(changes) or len(legs) < 4:
        raise ValueError("source has control changes after final checkpoint or lacks a post-load leg")
    return Plan(changes, expected, legs, first, errors)


def capture(out, route, private, game, locate_host, spool, *, native_sha, profile, compiler):
    start_timeout = time.monotonic_ns() + 180_000_000_000
    trace_path = out / NPAD_FILENAME
    clock = PublicationClock(trace_path)
    times = [entry[0] for entry in route.changes]
    timetable = {ordinal: (stamp, control) for stamp, ordinal, control in route.changes}
    schedule = [(0, 0, NEUTRAL)] + route.changes
    epoch = None
    completed = 0
    warm_active = False
    native_tail = ""
    stage = {"checkpoint": 1, "phase": "startup"}
    seen = []
    with os.fdopen(os.pidfd_open(game.pid), "rb", buffering=0) as watcher, \
            (out / "replay-checkpoints.jsonl").open("x") as report, ExitStack() as files:
        def receipt(kind, **detail):
            print(json.dumps(dict(kind=kind, monotonic_ns=time.monotonic_ns(), **detail)),
                  file=report, flush=True)

        def idle(until):
            delay = max(0, (until - time.monotonic_ns()) / 1e9)
            if select.select([watcher], [], [], min(delay, .015))[0]:
                raise RuntimeError("runner exited before route accepted")

        try:
            while (pid := locate_host()) is None:
                if time.monotonic_ns() >= start_timeout:
                    raise RuntimeError("no owned game host")
                idle(start_timeout)
            err = Path(os.readlink(f"/proc/{pid}/fd/2"))
            if err.name != "game.err":
                raise RuntimeError("cannot bind replay to owned run")
            run = err.parent
            (out / "owned-run.txt").write_text(f"{run}\n")
            installed = json.loads((run / "run.json").read_text())
            if (not os.path.samestat(Path(f"/proc/{pid}/exe").stat(), Path(installed["executable"]["path"]).stat())
                    or installed["native_code"]["sha256"] != native_sha
                    or Path(installed["profile"]) != profile
                    or installed["display"] != "gamescope-headless"):
                raise RuntimeError("loaded host, guest, profile or display differs from replay receipt")
            display = run_gamescope.display(pid)
            gate = VisualGate(run, menu_route=True)
            gate.seen.update(("shader-preparation-complete", "first-guest-present",
                              "video-delivery-started", "nonblank-video-source-delivered"))
            notices = files.enter_context(err.open(errors="replace"))

            def observe_notices():
                nonlocal completed, native_tail, warm_active
                text = native_tail + notices.read()
                if "\n" not in text:
                    native_tail = text
                    return
                text, native_tail = text.rsplit("\n", 1)
                completed = max([completed, *map(int, re.findall(
                    r"^input\.replay: completed leg=(\d+)", text, re.MULTILINE))])
                for line in text.splitlines():
                    if line == f"replay.cache_only active scope=native_guest compiler={compiler}":
                        warm_active = True
                    if line.startswith(("input.replay FAILED:", "ZELDA_NPAD_PUBLICATION: capture stopped:",
                                        "replay.cache_only miss ", "replay.cache_only unavailable ")):
                        raise RuntimeError(line)

            sample_path = spool.with_name("hid-replay.tsv")
            while not trace_path.is_file() or not sample_path.is_file():
                observe_notices()
                if time.monotonic_ns() >= start_timeout:
                    raise RuntimeError("no owned HID sampler/publication stream")
                idle(start_timeout)
            with trace_path.open() as trace, sample_path.open() as polls:
                columns(trace)
                sample_header = polls.readline()
                while not sample_header.endswith("\n") and time.monotonic_ns() < start_timeout:
                    idle(start_timeout)
                    polls.seek(0)
                    sample_header = polls.readline()
                if sample_header.rstrip("\n") != (
                        "monotonic_ns\tpresent_frame\tleg\tstate\tdeadline_ns\tbuttons\tlx\tly\trx\try"):
                    raise ValueError("no exact native HID sample clock")

                def observe():
                    nonlocal epoch
                    observe_notices()
                    while True:
                        offset = trace.tell()
                        raw = trace.readline()
                        if not raw.endswith("\n"):
                            trace.seek(offset)
                            break
                        previous_write = clock.last_after
                        ordinal, tick, control, before, after = parse(raw.rstrip("\n").split("\t"), clock)
                        sample = polls.readline()
                        if not sample.endswith("\n"):
                            raise RuntimeError(f"publication {ordinal} lacks its genuine HID poll")
                        sampled, _, _, state, deadline, *pad = map(int, sample.split("\t"))
                        if not previous_write <= sampled <= before or tuple(pad) != control:
                            raise RuntimeError(f"publication {ordinal} did not carry its paired HID sample")
                        if epoch is None:
                            epoch = (before + after) // 2
                            receipt("anchor", host=pid, candidate=[ordinal, tick, before, after],
                                    source=route.source_first, raw_alignment_ms=route.raw_alignment_ms,
                                    source_display="gamescope-sdl", candidate_display=installed["display"])
                        _, wanted_state, wanted = schedule[bisect_right(times, sampled - epoch)]
                        if control != wanted or (state and state != wanted_state):
                            raise RuntimeError(f"publication {ordinal} at +{(sampled - epoch)/1e9:.6f}s: "
                                               f"recorded timetable expected {wanted}, got {control}")
                        if deadline != (epoch + timetable[state][0] if state else 0):
                            raise RuntimeError(f"publication {ordinal} carried a shifted deadline")

                def until(deadline):
                    while True:
                        observe()
                        if time.monotonic_ns() >= deadline:
                            return
                        idle(deadline)

                def frame(path):
                    if run_gamescope.display(pid) != display:
                        raise RuntimeError("owned Gamescope display changed before capture")
                    if run_gamescope.capture(display, path, sys.stderr):
                        raise RuntimeError(f"owned screenshot failed for {path.name}")
                    with Image.open(path) as image:
                        return image.convert("RGB")

                def world_ready(deadline, after_loading):
                    until(deadline - 2_000_000_000)
                    attempt = 0
                    start = time.monotonic()
                    while time.monotonic_ns() < deadline:
                        gate.observe_log(time.monotonic() - start)
                        attempt += 1
                        path = out / f"pre-movement-{attempt:02}.png"
                        evidence = pixels(frame(path))
                        observe()
                        if (not gate.active_movies and TITLE_STOP in err.read_text(errors="replace")
                                and gate.present_after(after_loading) and evidence["classification"] == "nonblank"
                                and not evidence["loading_indicator"] and time.monotonic_ns() < deadline):
                            receipt("post-load-return", image=path.name, present_frame=gate.present_frame)
                            return
                        until(min(deadline, time.monotonic_ns() + 100_000_000))
                    raise RuntimeError("no rendered post-load return before original first movement deadline")

                while epoch is None and time.monotonic_ns() < start_timeout:
                    observe()
                    if epoch is None:
                        idle(start_timeout)
                if epoch is None:
                    raise RuntimeError("no first connected FullKey publication")
                if not warm_active:
                    raise RuntimeError("native guest cache-only mode not confirmed before input")
                for number, (anchor, (at, states)) in enumerate(zip(route.checkpoints, route.legs), 1):
                    stage.update(checkpoint=number, phase="arm")
                    first = epoch + states[0][0]
                    end = epoch + at
                    if number == 4:
                        stage["phase"] = "post-load visual return"
                        world_ready(first, seen[-1]["capture_started_ns"])
                    if time.monotonic_ns() >= first:
                        raise RuntimeError(f"would miss original first deadline for leg {number}; no retiming")
                    write_live_input(spool, "\n".join([f"{number} {end} strict", *(
                        f"{ordinal} {epoch + stamp} {controls_text(value)}"
                        for stamp, ordinal, value in states)]))
                    receipt("armed", leg=number, start_ns=first, end_ns=end, transitions=len(states))
                    stage["phase"] = "delivery"
                    until(end)
                    stage["phase"] = "visual comparison"
                    path = out / anchor["image"]
                    capture_started_ns = time.monotonic_ns()
                    frame(path)
                    observe()
                    if completed < number:
                        raise RuntimeError("no true HID poll sealed the timed leg during the neutral checkpoint")
                    result = compare_checkpoint(number, private / path.name, path)
                    result.update(capture_started_ns=capture_started_ns, source_anchor=anchor,
                                  last_candidate_publication=clock.ordinal)
                    seen.append(result)
                    receipt("visual", **result)
                    print(f"Checkpoint {number}: {result['status']}: {path}", flush=True)
                    if result["status"] == "fail":
                        raise RuntimeError(result["reason"])
                    if result["status"] == "ambiguous":
                        approval = out / f"checkpoint-{number:03}.approval"
                        if approval.exists():
                            raise RuntimeError("unexpected approval before checkpoint prompt")
                        deadline = (epoch + route.legs[number][1][0][0] if number < len(route.legs)
                                    else time.monotonic_ns() + 30_000_000_000)
                        print(f"Timed route attention: compare expected {private / path.name} and observed {path}; "
                              f"write pass or fail to {approval} before the next original deadline "
                              f"({max(0, (deadline - time.monotonic_ns()) / 1e9):.1f}s, {deadline} monotonic ns).",
                              flush=True)
                        while not approval.is_file() and time.monotonic_ns() < deadline:
                            observe()
                            idle(deadline)
                        decision = approval.read_text().strip() if approval.is_file() else "absent"
                        receipt("operator", checkpoint=number, decision=decision, deadline_ns=deadline)
                        if decision != "pass" or time.monotonic_ns() >= deadline:
                            raise RuntimeError(f"operator visual approval not received by deadline ({decision})")
                        result["operator"] = decision
                    elif result["status"] != "pass":
                        raise RuntimeError("unknown comparator verdict")
        except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
            receipt("first-miss", **stage, reason=str(error))
            print(f"Timed route attention: first miss at checkpoint {stage['checkpoint']} ({stage['phase']}): {error}",
                  file=sys.stderr, flush=True)
            return seen, dict(stage, reason=str(error))
    return seen, None
