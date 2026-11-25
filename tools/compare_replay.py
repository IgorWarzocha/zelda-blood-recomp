#!/usr/bin/env python3
"""Compare two completed, real game captures without rerunning the game."""
import argparse
from collections import Counter
import json
from pathlib import Path
import re
import statistics
import subprocess

from diagnostics.frame_causal import display_comparison, number, read_capture, word

EVENTS = ("replay_result", "native_accept", "cpu_visibility_stage", "cpu_native_fault_prefix")
PERF_LEAF = re.compile(r"^\s*(\d+) (\d+)\.(\d{1,9}):\s+[0-9a-fA-F]+ (.+)$")


def json_lines(path):
    if path.is_file():
        with path.open() as stream:
            return [json.loads(line) for line in stream if line.strip()]
    return []


def load_observation(run):
    checkpoints = json_lines(run / "checkpoints.jsonl")
    edge = next((row["elapsed"] for row in checkpoints
                 if row["stage"] == "automatic-input-complete" and row.get("presses") == 3), None)
    if edge is None:
        return None
    samples = [row for row in json_lines(run / "visual-samples.jsonl") if row["elapsed"] > edge]
    if not samples:
        return None
    # Find the first post-input dark period and its first subsequent light
    # sample. A later fade is not part of this transition. Pixels alone do
    # not identify the world or establish the exact moment Load completed.
    dark = None
    for sample in samples:
        if sample["maximum_rgb"] <= 16 and sample["black_fraction"] > 0.95:
            dark = sample
        elif dark is not None and sample["maximum_rgb"] > 16:
            return dict(last_dark_s=dark["elapsed"] - edge,
                        first_nondark_s=sample["elapsed"] - edge,
                        last_dark_image=dark["image"], first_nondark_image=sample["image"],
                        boundary="Relative to automatic input completion. Pixel bracket, not world acceptance.")
    return None


def perf_leaves(run, manifest, workers, start, end, limit):
    profile = run / "cpu-profile-private"
    sync_path, ips = profile / "synchronization.json", profile / "ips.txt"
    if not workers or not sync_path.is_file() or not ips.is_file():
        return None
    sync = json.loads(sync_path.read_text())
    recording = sync.get("recordings", {}).get("perf", {})
    command = recording.get("command", [])
    if sync.get("clock") != "CLOCK_MONOTONIC" or recording.get("ips.txt_returncode") != 0:
        return dict(unavailable="No successful monotonic perf export.")
    if sync.get("host_sha256") != manifest["executable"]["sha256"]:
        return dict(unavailable="Perf executable identity was not verified for this capture.")
    ack, stop = recording.get("enable_ack_ns"), recording.get("disable_ack_ns")
    if ack is None or stop is None or ack > start or stop < end:
        return dict(unavailable="Perf was not enabled for the full comparison interval.")
    sampling_hz = int(command[command.index("-F") + 1]) if "-F" in command else None
    counts = Counter()
    with ips.open() as stream:
        for line in stream:
            match = PERF_LEAF.match(line)
            if match is None:
                continue
            tid, seconds, fraction, symbol = match.groups()
            timestamp = int(seconds) * 10**9 + int(fraction.ljust(9, "0"))
            if int(tid) in workers and start <= timestamp <= end:
                counts[symbol.split(" (/", 1)[0]] += 1
    total = counts.total()
    return dict(samples=total, sampling_hz=sampling_hz,
                top=[dict(symbol=symbol, samples=count, percent=100 * count / total)
                     for symbol, count in counts.most_common(limit)],
                boundary="Sampled leaf instructions on replay workers, not wall time or caller attribution.")


def replay(run, intervals, leaf_limit):
    manifest = json.loads((run / "run.json").read_text())
    _, _, events = read_capture(run / "frame-causal.tsv")
    boundaries = [number(detail, "completed_ns", timestamp)
                  for timestamp, _, event, detail in events
                  if event in ("capture_start", "guest_present_complete")
                  and word(detail, "scope") == "guest"]
    result = dict(run=str(run), revision=manifest["revision"],
                  host_sha256=manifest["executable"]["sha256"],
                  compiler_id=manifest["executable"].get("expected_compiler_id"),
                  guest_sha256=manifest.get("native_code", {}).get("sha256"),
                  load_observation=load_observation(run))
    if len(boundaries) < 2:
        return result
    start, end = boundaries[0], boundaries[min(intervals, len(boundaries) - 1)]
    elapsed = []
    counts = Counter()
    workers = set()
    for timestamp, tid, event, detail in events:
        # Present publication precedes the corresponding guest completion.
        # Use precisely the interval covered by the display comparison.
        if not start < timestamp <= end:
            continue
        if event == "present_publication" and (ns := number(detail, "replay_ns")) is not None:
            elapsed.append(ns / 1e6)
        elif event == "span_begin" and word(detail, "kind") == "replay_job":
            workers.add(tid)
        elif event in EVENTS:
            counts[event] += 1
    result.update(replay_median_ms=statistics.median(elapsed) if elapsed else None,
                  successful_present_samples=len(elapsed),
                  events={key: counts[key] for key in EVENTS},
                  replay_cpu=perf_leaves(run, manifest, workers, start, end, leaf_limit))
    return result


def scene_preview(run, output):
    windows = sorted((path for path in (*run.glob("window-*.png"), *run.glob("window-*.webp"))
                      if re.fullmatch(r"window-\d+", path.stem)),
                     key=lambda path: int(path.stem.removeprefix("window-")))
    if not windows:
        raise ValueError(f"no existing window capture in {run}")
    subprocess.run(["magick", str(windows[-1]), "-resize", "560x", str(output)], check=True)
    return dict(source=windows[-1].name, preview=str(output), scene_requires_inspection=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--leaves", type=int, default=12, help="maximum CPU leaf symbols per run")
    parser.add_argument("--preview", type=Path, metavar="IMAGE",
                        help="downscale the candidate's latest saved window for manual scene verification")
    args = parser.parse_args()
    if args.leaves < 0:
        parser.error("--leaves must be nonnegative")
    try:
        display = display_comparison(args.before / "frame-causal.tsv", args.after / "frame-causal.tsv")
        comparison = display["comparison"] or {}
        reports = {
            label: replay(run, comparison.get("intervals", display[label]["guest_intervals"]),
                          args.leaves)
            for label, run in (("before", args.before), ("after", args.after))
        }
        report = dict(display=display, replay=reports)
        if args.preview:
            report["scene_preview"] = scene_preview(args.after, args.preview)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        parser.exit(2, f"compare_replay: {error}\n")
    print(json.dumps(report, indent=2))
    return 2 if display["blockers"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
