"""Validate observed CPU and device-clock overlap without relabeling checkpoints."""
import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import re
import signal

from diagnostics.frame_causal import guest_boundary, number, read_capture, word
import profile_phase_metrics
from profile_phase_summary import SUMMARY, publishable, query_tail, write_json


NAMES = ("options", "black-load", "visible-forest")
PERF_HEADER = re.compile(r"^\s*\d+\s+(\d+)\.(\d{9}):")
PERF_LOST = re.compile(r"\b(?:PERF_RECORD_LOST(?:_SAMPLES)?|LOST)\b")
COMPILER = re.compile(r"^nvn: pipeline preparation finished native=true compiler=([a-f0-9]{64})\b")


def bounds(name, phase, checkpoints):
    if name == "black-load":
        rows = phase.get("screenshots", [])
        if len(rows) >= 2:
            return rows[0]["end_ns"], rows[-1]["start_ns"]
    else:
        labels = phase.get("checkpoints", [])
        rows = [checkpoints[key] for key in labels]
        if len(rows) == 2 and all(row["classification"] == "nonblank" for row in rows):
            return rows[0]["end_ns"], rows[-1]["start_ns"]
    return None


def inside(span, ns):
    return span is not None and span[0] <= ns < span[1]


def perf_overlap(private, windows):
    samples = {name: dict(count=0) for name in windows}
    path = private / "ips.txt"
    lost, latest = 0, None
    if path.exists():
        with path.open() as lines:
            for line in lines:
                lost += bool(PERF_LOST.search(line))
                match = PERF_HEADER.match(line)
                if not match:
                    continue
                ns = int(match[1]) * 10**9 + int(match[2])
                latest = ns if latest is None else max(latest, ns)
                for name, span in windows.items():
                    if inside(span, ns):
                        sample = samples[name]
                        sample["count"] += 1
                        sample["first_ns"] = min(sample.get("first_ns", ns), ns)
                        sample["last_ns"] = max(sample.get("last_ns", ns), ns)
    return samples, lost, latest


def native_endpoints(result, submit, clocks):
    bits = number(result, "valid_bits")
    period = float(word(result, "period_ns"))
    half = 1 << (bits - 1)
    begin = number(submit, "before_lock_ns")
    if not clocks or begin is None:
        return None
    clock = min(clocks, key=lambda row: abs(begin - number(row, "host_ns")))
    reference = number(clock, "device_tick")
    host = number(clock, "host_ns")
    tolerance = number(clock, "max_deviation_ns")
    if abs(begin - host) + tolerance >= half * period:
        return None

    def convert(key):
        delta = ((number(result, key) - reference + half) % (2 * half)) - half
        return host + round(delta * period)

    left, right = convert("ticks_begin"), convert("ticks_end")
    return (left, right) if left >= begin - tolerance and right >= left else None


def native_overlap(run, events, windows, phases, joined_programs):
    submits, clocks = {}, defaultdict(list)
    for _, _, kind, row in events:
        owner = number(row, "owner")
        if kind == "nvn_queue_submit" and word(row, "result") == "Ok(())":
            submits[(owner, number(row, "batch"))] = row
        if kind == "gpu_clock" and number(row, "device_tick") is not None:
            clocks[owner].append(row)
    acknowledgments, accepted = {}, {}
    results, failures = defaultdict(dict), set()
    compilers = set()
    with (run / "game.err").open(errors="replace") as lines:
        for line in lines:
            if match := COMPILER.match(line):
                compilers.add(match[1])
            if line.startswith("nvn.probe_phase "):
                acknowledgments[number(line, "phase")] = number(line, "monotonic_ns")
                continue
            if not line.startswith(("nvn.probe_admit ", "nvn.gpu_program ")):
                continue
            key = tuple(number(line, field) for field in ("phase", "owner", "batch"))
            if line.startswith("nvn.probe_admit "):
                accepted[key] = number(line, "programs")
            elif " unavailable=" in line:
                failures.add(key)
            elif (slot := number(line, "slot")) is not None:
                results[key][slot] = line
    summaries = {}
    for name, phase in phases.items():
        generation = phase["generation"]
        row = Counter(admitted_batches=0, admitted_marks=0, physically_reported_batches=0, unavailable_batches=0,
                      incomplete_batches=0, joined_in_window_batches=0, calibrated_in_window_programs=0)
        window = windows.get(name)
        for key, count in accepted.items():
            gen, owner, batch = key
            if gen != generation:
                continue
            row["admitted_batches"] += 1
            row["admitted_marks"] += count + 1
            if key in failures:
                row["unavailable_batches"] += 1
                continue
            slots = results[key]
            if len(slots) != count or not count:
                row["incomplete_batches"] += 1
                continue
            row["physically_reported_batches"] += 1
            if (submit := submits.get((owner, batch))) is None:
                continue
            if not inside(window, number(submit, "before_lock_ns")):
                continue
            if not inside(window, number(submit, "returned_ns")):
                continue
            row["joined_in_window_batches"] += 1
            for slot, result in slots.items():
                endpoints = native_endpoints(result, submit, clocks[owner])
                if endpoints and all(inside(window, endpoint) for endpoint in endpoints):
                    row["calibrated_in_window_programs"] += 1
                    joined_programs[(gen, owner, batch, slot)] = result
        summaries[name] = dict(row, generation=generation,
                               host_phase_ack_ns=acknowledgments.get(generation))
    return summaries, next(iter(compilers)) if len(compilers) == 1 else None


def receipts(run, route, annotations=()):
    issues = []
    path = run / "frame-causal.tsv"
    try:
        header, footer, events = read_capture(path) if path.exists() else ("", None, [])
    except ValueError:
        issues.append("unreadable causal TSV; cannot attest joined trace windows")
        header, footer, events = "", None, []
    activation = min((ns for ns, _, kind, _ in events if kind == "capture_start"), default=None)
    cap_ns = number(header, "collection_cap_ns")
    end = min(activation + cap_ns, max(ns for ns, _, _, _ in events)) if activation and cap_ns else None
    if not activation or not footer or word(footer, "collection_cap_reached") != "true":
        issues.append("whole trace missing activation or timed completion")
    if footer and (number(footer, "dropped") != 0 or number(footer, "missing_gpu_results") != 0):
        issues.append("whole trace has drops or a missing Vulkan result tail")
    phases, checkpoints = route["phases"], route["checkpoints"]
    if route.get("error"):
        issues.append(route["error"])
    if route.get("missed_window"):
        issues.append(route["missed_window"])
    perf = route["perf"]
    ack_enable = perf.get("enable_ack_ns")
    ack_disable = perf.get("disable_ack_ns")
    status = perf.get("returncode")
    clean_close = status == 0 or (status == -signal.SIGINT and ack_disable is not None)
    if not clean_close or perf.get("forced_kill") or perf.get("ips.txt_returncode") != 0:
        issues.append("perf recording or export incomplete")
    # perf may finish normally when the target dies before the controller can
    # disable events. Keep actual exported samples; don't fabricate a stop ACK.
    sampled_prefix = ack_disable is None and status == 0 and perf.get("ips.txt_returncode") == 0
    if sampled_prefix:
        issues.append("no perf disable acknowledgment; only the observed sample prefix is usable")
    windows, overlaps = {}, {}
    for name in NAMES:
        observed = bounds(name, phases.get(name, {}), checkpoints)
        requested = phases.get(name, {}).get("request_ns")
        windows[name] = observed
        if observed and requested and activation and end and ack_enable and (ack_disable or sampled_prefix):
            start = max(observed[0], requested, activation, ack_enable)
            stop = min(observed[1], end, ack_disable or end)
            overlaps[name] = (start, stop) if start < stop else None
        else:
            overlaps[name] = None
    samples, lost, latest = perf_overlap(run / "cpu-profile-private", overlaps)
    if sampled_prefix:
        for name, window in overlaps.items():
            if window is not None:
                start, stop = window
                overlaps[name] = (start, min(stop, latest + 1)) if latest is not None and start <= latest else None
    if lost:
        issues.append(f"perf reported loss ({lost} records in whole export; per-window loss unknown)")
    joined_programs = {}
    native, compiler = native_overlap(run, events, overlaps, phases, joined_programs)
    receipt = dict(identity=route["identity"], host_pid=route["host_pid"], clock=route["clock"],
                   controller_sha256=route["controller_sha256"],
                   trigger_request_ns=route.get("trigger_request_ns"), load_input_ns=route.get("load_input_ns"),
                   scene_evidence="Screen checkpoints bracket candidate windows; inspect actual images to confirm Options and Forest. No inference over transitions.",
                   timing_acceptance=False, checkpoints=checkpoints,
                   trace=dict(activation_ns=activation, conservative_end_ns=end, footer=footer),
                   perf=dict(enable_ack_ns=ack_enable, disable_ack_ns=ack_disable,
                             last_observed_sample_ns=latest, returncode=status, lost_records=lost),
                   phases={}, issues=issues)
    for name, window in overlaps.items():
        counts = Counter()
        displayed = Counter()
        for ns, _, kind, detail in events:
            if inside(window, ns):
                counts[kind] += 1
            if (boundary := guest_boundary(kind, detail, ns)) and inside(window, boundary[0]):
                displayed[boundary[1]] += 1
        receipt["phases"][name] = dict(
            checkpoint_bracket_ns=windows[name], joined_interval_ns=window,
            requested_ns=phases.get(name, {}).get("request_ns"),
            cpu=samples[name], guest_presents=dict(displayed), trace_events=dict(counts),
            native_probe=native.get(name), black_checkpoints=phases.get(name, {}).get("screenshots"))
        if window is None:
            issues.append(f"{name}: no bounded screenshot/perf/causal overlap")
        elif not samples[name]["count"]:
            issues.append(f"{name}: no CPU samples in joined interval")
        if not native.get(name, {}).get("calibrated_in_window_programs"):
            issues.append(f"{name}: no calibrated native endpoints joined in interval")
        if name in phases and native[name]["host_phase_ack_ns"] is None:
            issues.append(f"{name}: no host acknowledgment of the native probe generation")
        if any(native.get(name, {}).get(key) for key in ("incomplete_batches", "unavailable_batches")):
            issues.append(f"{name}: native GPU result tail incomplete or unavailable")
    metrics = profile_phase_metrics.collect(run, events, overlaps, phases, joined_programs, compiler, end)
    public = publishable(run, route, receipt, query_tail(events, overlaps, footer), metrics,
                         compiler, annotations)
    write_json(run / "phased-receipt.json", receipt)
    write_json(run / SUMMARY, public)
    return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("--scene", nargs=2, action="append", default=[], metavar=("CHECKPOINT", "ANSWER"),
                        help="attach a shareable scene observation to an owned checkpoint; repeat as needed")
    args = parser.parse_args()
    run = args.run.resolve()
    route = json.loads((run / "phased-route.json").read_text())
    if "runner_returncode" not in route:
        parser.error("run and perf export have not finished")
    try:
        receipt = receipts(run, route, args.scene)
    except ValueError as error:
        parser.error(str(error))
    print(run / SUMMARY)
    return 2 if receipt["issues"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
