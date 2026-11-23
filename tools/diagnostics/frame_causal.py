#!/usr/bin/env python3
"""Read private focused or whole-run captures; envelopes are not GPU busy time."""
import argparse
import bisect
import collections
import contextlib
import io
import json
import re
from pathlib import Path

if __package__:
    from . import _execution_plans, _generated_regions, _publications
else:
    import _execution_plans, _generated_regions, _publications


def number(detail, key, default=None):
    match = re.search(rf"\b{key}=([0-9]+)\b", detail)
    return int(match[1]) if match else default


def word(detail, key):
    match = re.search(rf"\b{key}=(\S+)", detail)
    return match[1] if match else None


def guest_display(boundaries, header, footer):
    # Surface unavailability still produces guest completions. Their cadence
    # is not displayed FPS, even with a clean trace footer.
    boundaries.sort()
    longest = (0, 0)
    start, intervals = None, 0
    for time, displayed, _ in boundaries:
        if displayed != "true":
            start, intervals = None, 0
        elif start is None:
            start = time
        elif time > start:
            intervals += 1
            longest = max(longest, (intervals, time - start))
    observed = max(0, len(boundaries) - 1)
    counts = collections.Counter(displayed for _, displayed, _ in boundaries[1:])
    unknown = observed - counts["true"] - counts["false"]
    whole = word(header, "whole_run") == "true"
    planned_ns = number(header, "collection_cap_ns") if whole else None
    issues, limits = [], []
    if (len(boundaries) < 2 or boundaries[0][2] != "capture_start"
            or any(kind == "capture_start" for _, _, kind in boundaries[1:])):
        issues.append("no continuous guest display window")
    if footer is None or number(footer, "frames") != observed:
        issues.append("missing or incomplete frame-count footer")
    elif any(number(footer, key) != 0 for key in ("dropped", "missing_gpu_results")):
        issues.append("trace loss or missing GPU results")
    if whole and (not planned_ns or footer is None
                  or word(footer, "collection_cap_reached") != "true"):
        limits.append("configured collection window did not finish")
    if not whole and number(header, "frames") != observed:
        limits.append("configured frame count did not finish")
    if boundaries and boundaries[0][1] != "true":
        limits.append("initial boundary not displayed")
    if unknown:
        limits.append("unknown display status")
    if counts["false"]:
        limits.append("host presentation interrupted")
    if any(end <= begin for (begin, _, _), (end, _, _) in zip(boundaries, boundaries[1:])):
        issues.append("non-increasing frame times")
    intervals, elapsed = longest
    duration = boundaries[-1][0] - boundaries[0][0] if observed else 0
    observed_fps = intervals * 1e9 / elapsed if intervals else None
    return dict(guest_intervals=observed, displayed=counts["true"], not_displayed=counts["false"],
                unknown=unknown, seconds=duration / 1e9,
                guest_completion_hz=observed * 1e9 / duration if duration > 0 else None,
                displayed_fps=observed_fps,
                full_window=not issues and not limits,
                uninterrupted=dict(intervals=intervals, seconds=elapsed / 1e9,
                                   displayed_fps=observed_fps) if intervals else None,
                planned=dict(whole=whole, duration_ns=planned_ns,
                             whole_on_trigger=word(header, "whole_on_trigger") if whole else None,
                             frames=None if whole else number(header, "frames")),
                display_limits=limits, display_issues=issues)


def report_guest_display(summary):
    print(f"Guest display: {summary['displayed']} displayed, {summary['not_displayed']} not displayed, "
          f"{summary['unknown']} unknown after capture start (excludes host redraws).")
    if run := summary["uninterrupted"]:
        scope = "full window" if summary["full_window"] else "observed uninterrupted segment"
        print(f"Guest display: {run['intervals']} consecutive display intervals in {run['seconds']:.3f} s; "
              f"{run['displayed_fps']:.3f} displayed FPS ({scope}).")
    if limits := summary["display_limits"] + summary["display_issues"]:
        print("Guest display: restricted coverage: " + "; ".join(limits))


def guest_boundary(kind, detail, time):
    if kind in ("capture_start", "guest_present_complete") and word(detail, "scope") == "guest":
        return number(detail, "completed_ns", time), word(detail, "displayed"), kind
    return None


class Coverage:
    def __init__(self, intervals):
        merged = []
        for left, right in sorted(intervals):
            if right <= left:
                continue
            if merged and left <= merged[-1][1]:
                merged[-1] = (merged[-1][0], max(merged[-1][1], right))
            else:
                merged.append((left, right))
        self.starts = [left for left, _ in merged]
        self.ends = [right for _, right in merged]
        self.prefix = [0]
        for left, right in merged:
            self.prefix.append(self.prefix[-1] + right - left)

    def before(self, point):
        completed = bisect.bisect_right(self.ends, point)
        total = self.prefix[completed]
        if completed < len(self.starts):
            total += max(0, point - self.starts[completed])
        return total

    def between(self, start, end):
        return max(0, self.before(end) - self.before(start)) / 1e6


def coverage(intervals, start, end):
    return Coverage(intervals).between(start, end)


def read_capture(path, boundaries_only=False):
    header, footer = "", None
    rows = []
    with path.open() as trace:
        for line in trace:
            if line.startswith("# capture_end"):
                footer = line
            elif line.startswith("# frame-causal-"):
                header = line
            elif line.strip() and not line.startswith("#"):
                fields = line.split("\t", 3)
                if len(fields) != 4:
                    raise ValueError("malformed event row")
                time, tid, kind, detail = fields
                if boundaries_only:
                    if boundary := guest_boundary(kind, detail, int(time)):
                        rows.append(boundary)
                else:
                    rows.append((int(time), int(tid), kind, detail.rstrip("\n")))
    return header, footer, sorted(rows)


def display_comparison(first, second):
    def read(path):
        header, footer, boundaries = read_capture(path, boundaries_only=True)
        return guest_display(boundaries, header, footer), boundaries

    def visible_prefix(boundaries):
        count = 0
        for _, displayed, _ in boundaries:
            if displayed != "true":
                break
            count += 1
        return max(0, count - 1)

    (before, before_rows), (after, after_rows) = read(first), read(second)
    blockers = [f"{side}: {issue}" for side, result in (("before", before), ("after", after))
                 for issue in result["display_issues"]]
    if before["planned"] != after["planned"]:
        blockers.append("different configured capture windows")
    comparison = None
    if not blockers:
        if before["full_window"] and after["full_window"]:
            comparison = dict(scope="full_window", before_fps=before["displayed_fps"],
                              after_fps=after["displayed_fps"])
        elif intervals := min(visible_prefix(before_rows), visible_prefix(after_rows)):
            # Match the initial rendered frames, not a later/faster streak
            # from either run. Every interval includes its actual stall time.
            before_s = (before_rows[intervals][0] - before_rows[0][0]) / 1e9
            after_s = (after_rows[intervals][0] - after_rows[0][0]) / 1e9
            comparison = dict(scope="shared_displayed_prefix", intervals=intervals,
                              before_seconds=before_s, after_seconds=after_s,
                              before_fps=intervals / before_s, after_fps=intervals / after_s)
        else:
            blockers.append("no shared initial displayed interval")
    change = (comparison["after_fps"] / comparison["before_fps"] - 1) * 100 if comparison else None
    return dict(before=before, after=after, displayed_fps_change_pct=change,
                comparison=comparison, blockers=blockers,
                scope="Display coverage only; verify matching workload and settings separately.")


def compare_display(first, second):
    result = display_comparison(first, second)
    print(json.dumps(result, indent=2))
    return 2 if result["blockers"] else 0


def analyze(path):
    header, footer, events = read_capture(path)
    whole = word(header, "whole_run") == "true"
    issues = []
    if footer is None:
        issues.append("missing capture footer (writer incomplete)")
    else:
        for key in ("dropped", "missing_gpu_results"):
            if number(footer, key, 0):
                issues.append(f"{key}={number(footer, key)}")
        if not whole and number(footer, "frames") != 8:
            issues.append(f"captured frames={number(footer, 'frames')}, expected 8")
    if any(time == 0 for time, _, _, _ in events):
        issues.append("missing CPU clock")
    starts, spans = {}, collections.defaultdict(list)
    enqueue, commands, gpu, roots = {}, {}, [], {}
    boundaries, display_boundaries, clocks = [], [], {}
    guest_sources, guest_roots, phases = {}, {}, collections.defaultdict(list)
    outcomes = collections.Counter()
    waits, releases, video, missing = [], [], [], []
    bindings, jobs = {}, {}
    for time, tid, kind, detail in events:
        if "[detail_truncated]" in detail:
            issues.append("truncated event detail")
        if kind == "span_begin":
            starts[number(detail, "id")] = (time, tid, word(detail, "kind"), detail)
        elif kind == "span_end":
            begin = starts.pop(number(detail, "id"), None)
            if begin:
                spans[begin[2]].append((begin[0], time, begin[1], begin[3]))
                if begin[2] == "native_enqueue":
                    owner, last = number(begin[3], "owner"), number(begin[3], "token")
                    first = number(begin[3], "first_token", last)
                    # One enqueue can carry several bodies, each with its own signal.
                    for token in range(first, last + 1):
                        enqueue[(owner, token)] = (begin[0], time, begin[3])
        elif kind == "native_accept":
            owner, generation = number(detail, "owner"), number(detail, "generation")
            commands[(owner, generation, number(detail, "body"))] = (owner, number(detail, "token"))
            prologue = re.search(r"prologue=Some\(([0-9]+)\)", detail)
            if prologue:
                commands[(owner, generation, int(prologue[1]))] = (owner, number(detail, "token"))
        elif kind == "gpu_clock":
            clocks[number(detail, "owner")] = detail
        elif kind == "gpu_result":
            gpu.append((time, detail))
        elif kind in ("capture_start", "present_complete", "guest_present_complete"):
            frame = number(detail, "boundary_frame" if kind == "capture_start" else "frame")
            completed = number(detail, "completed_ns", time)
            boundaries.append((completed, frame))
            if word(detail, "scope") == "guest":
                guest_sources[frame] = number(detail, "source")
                if boundary := guest_boundary(kind, detail, time):
                    display_boundaries.append(boundary)
        elif kind == "guest_present_publication":
            guest_roots[number(detail, "frame")] = detail
        elif kind == "present_publication":
            roots[number(detail, "frame")] = detail
        elif kind == "wsi_unavailable":
            outcomes[word(detail, "reason")] += 1
        elif kind == "wsi_acquired":
            outcomes["Acquired"] += 1
        elif kind == "replay_phase":
            source = re.search(r"resource=Some\(\(([0-9]+),", detail)
            key = (word(detail, "scope"), word(detail, "phase"), source[1] if source else "unknown")
            phases[key].append((number(detail, "begin_ns"), number(detail, "end_ns")))
        elif kind == "host_interval":
            left, right = number(detail, "begin_ns"), number(detail, "end_ns")
            if left is not None and right is not None:
                spans[word(detail, "kind")].append((left, right, tid, detail))
        elif kind == "event_wait":
            waits.append((time, detail))
        elif kind == "event_release":
            releases.append((time, detail))
        elif kind == "video_delivered":
            video.append((time, detail))
        elif kind == "missing_edge":
            missing.append(detail)
        elif kind == "job_native_binding":
            bindings[number(detail, "ticket")] = detail
        elif kind in ("job_enqueue", "present_enqueue"):
            jobs[number(detail, "ticket")] = detail
    if not clocks:
        issues.append("no host/GPU calibration")
    if (not whole and len(boundaries) != 9) or (whole and len(boundaries) < 2):
        expected = "at least 2" if whole else "9 including capture start"
        issues.append(f"present boundaries={len(boundaries)}, expected {expected}")
    if whole and footer and number(footer, "frames") != len(boundaries) - 1:
        issues.append("whole-run footer and present-boundary counts disagree")
    envelopes = []
    if clocks:
        for owner, clock in clocks.items():
            print(f"GPU owner {owner} calibration max deviation: {number(clock, 'max_deviation_ns', 0) / 1e3:.3f} us")
        for observed, detail in gpu:
            clock = clocks.get(number(detail, "owner"))
            if clock is None:
                issues.append("GPU result lacks its owner's calibration")
                continue
            reference, host = number(clock, "device_tick"), number(clock, "host_ns")
            if "result=Ok" not in detail:
                issues.append("GPU result not successful")
                continue
            period = float(word(detail, "period_ns"))
            bits = number(detail, "valid_bits")
            if observed - host >= (1 << (bits - 1)) * period:
                issues.append("GPU clock wrap ambiguity")
                continue
            def convert(tick):
                delta = (tick - reference) & ((1 << bits) - 1)
                if delta >= 1 << (bits - 1):
                    delta -= 1 << bits
                return host + round(delta * period)
            left, right = convert(number(detail, "ticks_begin")), convert(number(detail, "ticks_end"))
            if right < left:
                issues.append("invalid GPU envelope order")
                continue
            key = (number(detail, "owner"), number(detail, "generation"), number(detail, "command"))
            envelopes.append((left, right, commands.get(key), word(detail, "label")))
    if guest_sources:
        roots = guest_roots
    scope = "guest-present completion (independent of WSI)" if guest_sources else "successful host present (legacy capture)"
    if whole and boundaries:
        print(f"Whole-run overview: {len(boundaries) - 1} guest intervals, {(boundaries[-1][0] - boundaries[0][0]) / 1e9:.3f} seconds; filtered queue/frame edges, not per-SVC detail.")
    if display_boundaries:
        display = guest_display(display_boundaries, header, footer)
        report_guest_display(display)
        _execution_plans.report(_execution_plans.summarize(events, display_boundaries, display))
        _generated_regions.report(_generated_regions.summarize(events, display_boundaries, display))
        _publications.report(_publications.summarize(events, display_boundaries, display))
    print(f"Per {scope} interval; CPU/queue envelopes overlap and MUST NOT be added.")
    if outcomes:
        print("WSI outcomes:", dict(outcomes))
    print("frame interval_ms replay_ms packet_ms enqueue_ms video_ms wsi_ms gpu_envelope_ms")
    kinds = [("replay_job",), ("packet_analysis", "packet_capture"), ("native_enqueue",),
             ("video_nv12", "video_submit", "video_acquire"), ("wsi_acquire", "wsi_present")]
    # Whole captures contain thousands of frames. Build each exact interval
    # union once instead of sorting every span again for every frame.
    indexes = [Coverage((a, b) for kind in group for a, b, _, _ in spans[kind])
               for group in kinds]
    indexes.append(Coverage((a, b) for a, b, _, _ in envelopes))
    for (left, _), (right, frame) in zip(boundaries, boundaries[1:]):
        row = [frame, (right - left) / 1e6,
               *(index.between(left, right) for index in indexes)]
        print(row[0], *(f"{value:.3f}" for value in row[1:]))
        if frame not in roots:
            issues.append(f"frame {frame} missing original publication ticket")
    if boundaries and phases:
        left, right = boundaries[0][0], boundaries[-1][0]
        costs = sorted(((coverage(intervals, left, right), key, len(intervals))
                        for key, intervals in phases.items()), reverse=True)
        print("Replay phase/source candidates (>=100us observations, nested wall envelopes NOT additive):")
        for ms, (kind, phase, source), count in costs[:12]:
            print(f"Phase {kind}/{phase} source={source} observed_ms={ms:.3f} samples={count}")
    print("Native queue envelope gaps >0.1ms; late CPU enqueue is a lower bound, not shader cost:")
    end = None
    for left, right, token, label in sorted(envelopes):
        if end is not None and left - end > 100_000 and boundaries and boundaries[0][0] <= left <= boundaries[-1][0]:
            queued = enqueue.get(token)
            deviation = number(clocks.get(token[0], ""), "max_deviation_ns", 0) if token else 0
            late = max(0, min(left, queued[0]) - end - deviation) / 1e6 if queued else None
            print(f" token={token} label={label} gap_ms={(left-end)/1e6:.3f} CPU_not_enqueued_ms={late} enqueue={queued[2] if queued else 'MISSING'}")
        end = max(end or right, right)
    print(f"Observed waits={len(waits)} releases={len(releases)} video pictures={len(video)}; unmatched early/late spans={len(starts)}")
    print("Frame roots (ticket -> real native binding; omitted predecessors remain unknown):")
    for frame, detail in sorted(roots.items()):
        ticket = re.search(r"ticket=Some\(([0-9]+)\)", detail)
        ticket = int(ticket[1]) if ticket else None
        print(frame, detail, "binding:", bindings.get(ticket, "MISSING"), "queue:", jobs.get(ticket, "MISSING"))
    for detail in missing:
        print("MISSING EDGE:", detail)
    for issue in sorted(set(issues)):
        print("INCOMPLETE:", issue)
    print("GPU envelopes include queue dependencies, not GPU busy time. Use exact wait-producer/ticket edges in the private trace before claiming a dominant critical path.")
    return 1 if issues else 0


def collect(out, phase):
    if phase == "build":
        return []
    run = json.loads((out / "run.json").read_text())
    configured = run.get("flags", {}).get("ZELDA_FRAME_CAUSAL_TRACE")
    if not configured:
        return ["No bounded frame-causal trace requested; critical path unmeasured."]
    path = Path(configured)
    if not path.is_file():
        return [f"Requested frame-causal trace missing: {path}"]
    output = io.StringIO()
    with contextlib.redirect_stdout(output):
        analyze(path)
    lines = output.getvalue().splitlines()
    # Keep recurring health/frame facts; the standalone entry retains exact edges.
    summary = [line for line in lines if (
        line.startswith(("Whole-run", "Guest display:", "Execution plans:", "Generated regions:", "Publications:", "GPU owner", "Per ", "frame interval", "WSI outcomes:", "Phase ", "Observed waits", "INCOMPLETE:", "GPU envelopes"))
        or re.match(r"^[0-9]+ [0-9.]+ ", line)
    )]
    return [f"Private frame-causal evidence: {path}"] + summary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--compare-display", type=Path, metavar="CANDIDATE",
                        help="compare full display windows, or their shared initial displayed intervals")
    mode.add_argument("--execution-plans", action="store_true",
                        help="emit exact-display execution-plan coverage and qualified counter deltas")
    mode.add_argument("--generated-regions", action="store_true",
                        help="emit generated region coverage inside completed display intervals")
    mode.add_argument("--publications", action="store_true",
                        help="emit publication deltas with actual snapshot spans and display offsets")
    parser.add_argument("--display-intervals", type=int,
                        help="limit generated coverage or publication window to this shared initial display prefix")
    args = parser.parse_args()
    if args.display_intervals is not None and (not (args.generated_regions or args.publications) or args.display_intervals < 1):
        parser.error("--display-intervals requires --generated-regions or --publications and a positive count")
    if args.execution_plans or args.generated_regions or args.publications:
        header, footer, events = read_capture(args.trace)
        boundaries = [boundary for time, _, kind, detail in events
                      if (boundary := guest_boundary(kind, detail, time))]
        display = guest_display(boundaries, header, footer)
        if args.publications:
            result = _publications.summarize(events, boundaries, display, args.display_intervals)
        elif args.generated_regions:
            result = _generated_regions.summarize(events, boundaries, display, args.display_intervals)
        else:
            result = _execution_plans.summarize(events, boundaries, display)
        print(json.dumps(result, indent=2))
    else:
        raise SystemExit(compare_display(args.trace, args.compare_display) if args.compare_display
                         else analyze(args.trace))
