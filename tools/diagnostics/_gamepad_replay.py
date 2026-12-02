"""Recover wall-time state changes from a paired raw and logical gamepad take."""

from collections import Counter, defaultdict
import json
from math import hypot
import os
from pathlib import Path
import re
import select
import sys
import time

from ._gamepad_readiness import (
    bind_source, clock_summary, gameplay_progress, logical_samples, present_anchor, read_jsonl, source_publication,
)
from ._gamepad_route import ABS, KEY, SYN, align, pause_receipts, read_evemu, route_metadata
from PIL import Image
from ._gamepad_delivery import trace_delivery
from run_input_route import MENUS, menu_visible, write_live_input
from run_visual import VisualGate, pixels
import run_gamescope


STICKS = {"LSTICK": (0, 1), "RSTICK": (3, 4)}
# This decoder admits the observed Xbox evemu layout, not arbitrary SDL maps.
KEYS = {304: "A", 305: "B", 307: "X", 308: "Y", 310: "L", 311: "R",
        314: "MINUS", 315: "PLUS", 317: "LS", 318: "RS"}
HATS = {16: {-1: "LEFT", 0: None, 1: "RIGHT"}, 17: {-1: "UP", 0: None, 1: "DOWN"}}


def logical_states(records):
    sticks, buttons = defaultdict(list), []
    for sample in records:
        if sample.control in STICKS:
            sticks[sample.control].append(sample.values)
        else:
            buttons.append(sample.control)
    return sticks, buttons


def candidate_stick(x, y, dead):
    # Match the native radial mapping in input/map/eval.rs::pad_stick. The
    # logical take corroborates it point for point before using intermediate
    # physical values that the legacy recorder deliberately quantised away.
    magnitude = hypot(x, y)
    if magnitude <= dead * 32767:
        return 0, 0
    scale = (min(magnitude, 32767) - dead * 32767) / (1 - dead) / magnitude
    return round(x * scale), round(y * scale)


def recover(take, dead):
    records = logical_samples(take / "guest-input.txt")
    if not records or any(row.clock != "tick" or row.at != 0 for row in records):
        raise ValueError("raw-state recovery expects the paired nonadvancing legacy logical receipt")
    logical, logical_buttons = logical_states(records)
    axes, values, events = read_evemu(take / "xbox.evemu")
    if any((axes[axis].min, axes[axis].max) != (-32768, 32767)
           for pair in STICKS.values() for axis in pair):
        raise ValueError("take does not have the expected Xbox stick ranges")
    if any(values[axis] for axis in HATS):
        raise ValueError("controller hat was not initially neutral")
    raw = defaultdict(list)
    changes = defaultdict(dict)
    buttons, edges = set(), []
    raw_buttons = Counter()
    projected = {}
    for t, kind, code, value in events:
        if kind == KEY:
            if code not in KEYS:
                raise ValueError(f"{t:.6f}: unsupported raw button {code}")
            name = KEYS[code]
            if value == 1:
                raw_buttons[name] += 1
                buttons.add(name)
            elif value == 0:
                buttons.discard(name)
            else:
                raise ValueError(f"{t:.6f}: unexpected raw key value {value}")
            edges.append((t, name, bool(value)))
        elif kind == ABS:
            if code in HATS:
                old, new = HATS[code][values[code]], HATS[code][value]
                if old != new:
                    if old:
                        buttons.discard(old)
                        edges.append((t, old, False))
                    if new:
                        raw_buttons[new] += 1
                        buttons.add(new)
                        edges.append((t, new, True))
            elif code in (2, 5) and value != axes[code].min:
                raise ValueError(f"{t:.6f}: take uses an unqualified trigger")
            values[code] = value
        elif (kind, code) == (SYN, 0):
            changes[t]["buttons"] = tuple(sorted(buttons))
            for name, (x, y) in STICKS.items():
                sample = candidate_stick(values[x], -values[y], dead)
                if sample != projected.get(name):
                    raw[name].append((t, sample))
                    projected[name] = sample
    if raw_buttons != Counter(logical_buttons) or buttons:
        raise ValueError(f"raw/logical button counts differ: {raw_buttons} vs {logical_buttons}")

    complete = {t: change.copy() for t, change in changes.items()}
    for name in STICKS:
        samples, cursor = raw[name], 0
        for t, sample in samples:
            complete.setdefault(t, {})[name] = sample
        for value in logical[name]:
            at = next((i for i in range(cursor, len(samples)) if samples[i][1] == value), None)
            if at is None:
                raise ValueError(f"{name} state {value} has no exact ordered raw match")
            t, _ = samples[at]
            changes[t][name] = value
            cursor = at + 1
        for t, sample in samples:
            if sample == (0, 0):
                changes.setdefault(t, {})[name] = (0, 0)

    return timeline_from(changes), timeline_from(complete), edges


def timeline_from(changes):
    lanes, previous, timeline = {}, "", []
    for t, change in sorted(changes.items()):
        lanes.update(change)
        tokens = list(lanes.get("buttons", ()))
        for name in STICKS:
            x, y = lanes.get(name, (0, 0))
            if x or y:
                tokens.append(f"{name}:{x}:{y}")
        line = " ".join(tokens)
        if line != previous:
            timeline.append((t, line))
            previous = line
    return timeline


def sampled_controls(source, replay):
    wanted_rows, sampled_rows = logical_samples(source), logical_samples(replay)
    wanted, wanted_buttons = logical_states(wanted_rows)
    sampled, sampled_buttons = logical_states(sampled_rows)
    same = bool(wanted_rows and sampled_rows and wanted_buttons == sampled_buttons
                and all(wanted[side] == sampled[side] for side in STICKS))
    return dict(sequence_equal=same,
                buttons=dict(source=Counter(wanted_buttons), replay=Counter(sampled_buttons)),
                sticks={side: dict(source=len(wanted[side]), replay=len(sampled[side])) for side in STICKS},
                meaning="Per-stick value order and button record order. No poll timing or scene proof.")


def source_time(log, origin):
    first = present_anchor(log)
    if first is None:
        raise ValueError("source game log lacks a real present clock bridge/counter")
    # Use the first reported nonzero presentation, not a fabricated guest tick.
    return first - origin


def route_report(plan, source=None, trial=None):
    publication = source_publication(plan.take, source)
    source_samples = logical_samples(plan.take / "guest-input.txt")
    clocks = clock_summary(source_samples)
    meta = route_metadata(plan.take)
    progress = (gameplay_progress(source, bind_source(source, meta.get("source_take", plan.take.name)))
                if source is not None else None)
    # Legacy rows have no observation timestamps. For the original take, the
    # loaded scene sequence and genuine raw actions after its first gameplay
    # pause witness use; a wholly static clock cannot place any of those rows.
    acted_after_load = any(stamp > plan.first_gameplay_pause and line
                           for stamp, line in plan.timeline if stamp < plan.end)
    witnessed = progress is not None and acted_after_load
    timing = ("supplemental" if publication["status"] != "legacy"
              else "stalled" if witnessed and clocks and not any(lane["advances"] for lane in clocks.values())
              else "unverified")
    images = [row["image"] for row in plan.pauses.values() if "image" in row]
    reference_present = [name for name in images if (plan.references / name).is_file()]
    delivery = dict(status="not-tested")
    captured = []
    if trial is not None:
        delivery = sampled_controls(plan.take / "guest-input.txt", trial / "guest-input.txt")
        delivery["status"] = "sample-order-match" if delivery["sequence_equal"] else "different-or-missing"
        delivery["poll_time_equivalence"] = "unverified"
        delivery["trial_clock_observations"] = clock_summary(logical_samples(trial / "guest-input.txt"))
        log = trial / "replay.jsonl"
        rows = read_jsonl(log) if log.is_file() else []
        if (trace := trace_delivery(trial, rows)) is not None:
            delivery["native_trace"] = trace
            complete = (trace["verified_sampled_prefix"] and trace["after_last_poll"] == 0
                        and trace["published_unpaired_tail"] < 64
                        and set(trace["publication_status"]) == {"ok"}
                        and any(row.get("event") == "emitted" for row in rows))
            delivery["native_deadline_delivery"] = "verified" if complete else "incomplete"
        submitted = [(row.get("raw_seconds"), row.get("line")) for row in rows if row.get("event") == "control"]
        anchor = next((row for row in rows if row.get("event") == "present-anchor"), {})
        model = anchor.get("control_model", "legacy-logical")
        delivery["control_model"] = model
        timeline = {"legacy-logical": plan.legacy, "complete-raw": plan.timeline}.get(model, [])
        delivery["submitted_states"] = len(submitted)
        delivery["submission_matches_route"] = bool(timeline and submitted == [
            state for state in timeline if state[0] <= plan.end])
        if delivery["sequence_equal"] and not delivery["submission_matches_route"]:
            delivery["status"] = "submission-unverified"
        for row in rows:
            if (row.get("event") == "pause" and row.get("raw_seconds") in plan.pauses
                    and row.get("image") == plan.pauses[row["raw_seconds"]].get("image")
                    and row.get("image") in images and (trial / row["image"]).is_file()):
                captured.append(row["image"])
    return dict(raw_timed_evidence=dict(status="aligned", recovered_states=len(plan.timeline),
                                        corroborated_logical_states=len(plan.legacy),
                                        first_present_raw_seconds=plan.first, pause_due_raw_seconds=list(plan.pauses)),
                logical_sample_timing=dict(status=timing, clocks=clocks, source_gameplay=progress,
                                           controls_after_first_gameplay_pause=acted_after_load),
                source_guest_publication=publication,
                replay_delivery=delivery,
                checkpoints=dict(status="unverified", expected=len(plan.pauses), private_reference_dir=str(plan.references),
                                 reference_pngs=reference_present, trial_pngs=captured,
                                 reason="Captured images require checking actual scene landmarks against the references."),
                replay_readiness=("failed" if (timing == "stalled"
                                               or publication["status"] not in ("legacy", "verified")
                                               or delivery["status"] == "different-or-missing")
                                  else "unverified"))


class Replay:
    def __init__(self, take, source, load_after, pause_seconds, deadzone, references=None):
        self.take = take
        self.references = references or take
        meta = route_metadata(take)
        load_after = load_after or meta.get("load_after_pause")
        if not isinstance(load_after, int):
            raise ValueError("route needs --load-after-pause or route.json metadata")
        rows, seconds = pause_receipts(take, meta.get("pause_seconds", pause_seconds))
        pauses, origin, _, _ = align(take, rows, seconds, 50)
        self.first = meta.get("first_observed_present_raw_seconds")
        self.manifest = None
        if source is not None:
            if "source_run" in meta and meta["source_run"] != source.name:
                raise ValueError("private source run ID does not match route.json")
            self.manifest = json.loads((source / "run.json").read_text())
            checked_first = source_time(bind_source(source, meta.get("source_take", take.name)), origin)
            if self.first is not None and abs(self.first - checked_first) > 1e-6:
                raise ValueError("private source first-present anchor differs from route.json")
            self.first = checked_first
        if self.first is None:
            raise ValueError("route has no source first-present anchor")
        self.legacy, self.timeline, edges = recover(take, deadzone)
        if not 0 < load_after < len(pauses):
            raise ValueError("--load-after-pause must precede at least one gameplay pause")
        begin, end = (pause.due for pause in pauses[load_after - 1:load_after + 1])
        load = [stamp for stamp, token, down in edges if begin < stamp < end and token == "A" and down]
        if len(load) != len(MENUS):
            raise ValueError(f"expected three recorded load presses between pauses {load_after} and {load_after + 1}")
        self.menus = dict(zip(load, MENUS))
        self.pauses = {pause.due: row for pause, row in zip(pauses, rows)}
        self.end = pauses[-1].due
        self.first_gameplay_pause = end
        # The first left-stick activity after the load is the navigation boundary.
        self.world = next((stamp for stamp, line in self.timeline
                           if load[-1] < stamp < end and "LSTICK:" in line), None)
        if self.world is None or self.timeline[0][0] <= self.first:
            raise ValueError("no supported readiness boundary for this take")
        self.legs = []
        boundaries = sorted([*self.menus, self.world, self.end])
        previous = self.first
        indexed = list(enumerate(self.timeline, 1))
        for boundary in boundaries:
            leg = [(i, stamp, line) for i, (stamp, line) in indexed if previous <= stamp < boundary]
            if not leg or leg[-1][2]:
                raise ValueError(f"leg ending before {boundary:.6f} has no neutral handoff")
            self.legs.append(leg)
            previous = boundary

    def run(self, out, runner, locate_host, spool, log, *, build=False):
        def receipt(event, **fields):
            print(json.dumps(dict(event=event, monotonic_ns=time.monotonic_ns(), **fields)),
                  file=log, flush=True)

        with os.fdopen(os.pidfd_open(runner.pid), "rb", buffering=0) as watcher:
            def wait(until):
                timeout = max(0, until - time.monotonic())
                if select.select([watcher], [], [], timeout)[0]:
                    raise RuntimeError("game runner exited before replay completed")

            expires = time.monotonic() + (1200 if build else 180)
            pid, run_dir, anchor = None, None, None
            while time.monotonic() < expires:
                pid = pid or locate_host()
                if pid is not None:
                    if run_dir is None:
                        log_path = Path(os.readlink(f"/proc/{pid}/fd/2"))
                        if log_path.name != "game.err":
                            raise RuntimeError("owned game has no dedicated game.err")
                        run_dir = log_path.parent
                        candidate = json.loads((run_dir / "run.json").read_text())
                        if candidate["native_code"]["sha256"] != self.manifest["native_code"]["sha256"]:
                            raise RuntimeError("replay guest differs from the source take")
                        if not os.path.samestat(Path(f"/proc/{pid}/exe").stat(),
                                               Path(candidate["executable"]["path"]).stat()):
                            raise RuntimeError("owned process is not the runner's candidate executable")
                        (out / "owned-run.txt").write_text(f"{run_dir}\n")
                        receipt("identity", candidate=candidate["executable"],
                                source=self.manifest["executable"], guest=candidate["native_code"],
                                profile=candidate["profile"])
                    anchor = present_anchor((run_dir / "game.err").read_text(errors="replace"))
                    if anchor is not None:
                        break
                wait(time.monotonic() + .2)
            if anchor is None:
                raise RuntimeError("no real guest presentation for replay readiness")
            display = run_gamescope.display(pid)
            gate = VisualGate(run_dir, menu_route=True)
            # This reader only needs counters and movie lifecycle, not a
            # second publisher of the runner's existing checkpoints.
            gate.seen.update(("shader-preparation-complete", "first-guest-present",
                              "video-delivery-started", "nonblank-video-source-delivered"))
            gate_zero = time.monotonic()
            origin = anchor - self.first
            notice_offset, notice_tail, completed = 0, "", 0

            def native_progress():
                nonlocal notice_offset, notice_tail, completed
                with (run_dir / "game.err").open(errors="replace") as file:
                    file.seek(notice_offset)
                    text = notice_tail + file.read()
                    notice_offset = file.tell()
                if "\n" not in text:
                    notice_tail = text
                    return
                text, notice_tail = text.rsplit("\n", 1)
                failure = next((line for line in text.splitlines() if line.startswith("input.replay FAILED:")), None)
                if failure:
                    raise RuntimeError(failure)
                for number in re.findall(r"input\.replay: completed leg=(\d+)", text):
                    completed = max(completed, int(number))

            def wait_for_leg(number):
                until = time.monotonic() + 15
                while completed < number:
                    native_progress()
                    if completed >= number:
                        return
                    if time.monotonic() >= until:
                        raise RuntimeError(f"no true HID poll completed replay leg {number}")
                    wait(time.monotonic() + .02)

            receipt("present-anchor", host_pid=pid, source_raw_seconds=self.first, runner=str(run_dir),
                    control_states=len(self.timeline), control_model="complete-raw",
                    raw_logical_alignment="exact ordered states")

            def frame(path):
                if run_gamescope.capture(display, path, sys.stderr):
                    raise RuntimeError("owned Gamescope screenshot did not complete")
                with Image.open(path) as image:
                    return image.convert("RGB")

            def ready_at(stamp, label, condition):
                start = time.monotonic()
                path = out / f"gate-{label}.png"
                calls = 0
                while time.monotonic() < start + 15:
                    gate.observe_log(time.monotonic() - gate_zero)
                    path.unlink(missing_ok=True)
                    calls += 1
                    image = frame(path)
                    if condition(image):
                        delay = time.monotonic() - start
                        receipt("gate", gate=label, raw_seconds=stamp, delay_ms=round(delay * 1000, 2),
                                attempts=calls, present_frame=gate.present_frame, image=path.name)
                        return
                    wait(time.monotonic() + .3)
                raise RuntimeError(f"rendered {label} gate did not qualify (see {path})")

            def stage(number, states):
                nonlocal origin
                first = states[0][1]
                adjusted = max(origin, time.monotonic() + .25 - first)
                shift_ms = (adjusted - origin) * 1000
                origin = adjusted
                end_ns = round((origin + states[-1][1] + .05) * 1e9)
                rows = [f"{number} {end_ns}"]
                for i, stamp, line in states:
                    rows.append(f"{i} {round((origin + stamp) * 1e9)} {line}")
                write_live_input(spool, "\n".join(rows))
                receipt("leg", leg=number, first_raw_seconds=first, shift_ms=round(shift_ms, 3))
                for i, stamp, line in states:
                    receipt("control", state=i, leg=number, raw_seconds=stamp,
                            deadline_ns=round((origin + stamp) * 1e9), line=line)

            stage(1, self.legs[0])
            events = [(leg[0][1], 1, number) for number, leg in enumerate(self.legs[1:], 2)]
            events.extend((stamp, 0, row) for stamp, row in self.pauses.items())
            examined = 0
            for stamp, action, value in sorted(events):
                if action == 0:
                    wait(origin + stamp)
                    native_progress()
                    image_name = value["image"]
                    path = out / image_name
                    capture_start = time.monotonic_ns()
                    frame(path)
                    gate.observe_log(time.monotonic() - gate_zero)
                    receipt("pause", raw_seconds=stamp, image=image_name,
                            capture_started_ns=capture_start, present_frame=gate.present_frame,
                            source_image=str(self.references / image_name), pause=value["pause"])
                    examined += 1
                    print(f"Replay pause {value['pause']:03}: {path}", flush=True)
                    continue
                # Observe the existing readiness gate before the target time so
                # an on-time gate doesn't stretch the original controller tail.
                wait(origin + stamp - 1.1)
                if menu := self.menus.get(stamp):
                    ready_at(stamp, menu, lambda image: bool(gate.active_movies) and menu_visible(image, menu))
                elif stamp == self.world:
                    ready_at(stamp, "post-load-nonblank", lambda image: not gate.active_movies
                             and pixels(image)["classification"] == "nonblank")
                wait_for_leg(value - 1)
                stage(value, self.legs[value - 1])
            receipt("emitted", pauses=examined,
                    meaning="prebuffered schedule and image captures, not proof of landmark match")
