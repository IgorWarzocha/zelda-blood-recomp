#!/usr/bin/env python3
"""Read existing normal-run logs. No process launch or performance sampling."""
import argparse
import collections
import json
import re
import statistics
from pathlib import Path


def stats(values):
    values = [v for v in values if isinstance(v, (int, float))]
    return ({"n": len(values), "mean": statistics.mean(values),
             "median": statistics.median(values), "min": min(values),
             "max": max(values)} if values else {"n": 0})


def fields(line):
    result = dict(re.findall(r"\b([A-Za-z0-9_]+)=([^\s;]+)", line))
    for key, value in result.items():
        if value.isdecimal():
            result[key] = int(value)
    return result


def json_file(path):
    return json.loads(path.read_text()) if path.exists() else None


def analyse(path):
    lines = (path / "game.err").read_text(errors="replace").splitlines()
    run = json_file(path / "run.json")
    progress, hud_raw, phases, roots, admissions, video = [], [], [], [], [], []
    retained_roots, retained_admission = {}, {}
    errors = collections.Counter()
    last_hud_wall_ns = None
    for number, line in enumerate(lines, 1):
        if line.startswith("nvn.replay_progress "):
            f = fields(line)
            match = re.search(r"present_outcomes=\[not_displayed,displayed\]:\[(\d+), (\d+)\]", line)
            if match:
                progress.append({"line": number, "elapsed_ms": f["elapsed_ms"],
                                 "wall_ns": f["wall_ns"], "not_displayed": int(match[1]),
                                 "displayed": int(match[2])})
        elif line.startswith("hud.live:"):
            f = fields(line)
            guest = re.search(r"Guest presents: ([\d.]+) fps", line)
            movie = re.search(r"Movie delivery: ([\d.]+)% / ([\d.]+) fps", line)
            last_hud_wall_ns = f["unix_ms"] * 1000000
            if guest:
                hud_raw.append({"line": number, "wall_ns": last_hud_wall_ns,
                                "guest_fps": float(guest[1]),
                                "movie_percent": float(movie[1]) if movie else None,
                                "movie_fps": float(movie[2]) if movie else None})
        elif line.startswith("nvn.replay_cpu summary="):
            f = fields(line)
            f["line"] = number
            f["phases_wall_us"] = {k: int(v) for k, v in re.findall(r"([^,:]+):(\d+)", f["phases_wall_us"])}
            phases.append(f)
        elif line.startswith("nvn.root_proofs_current "):
            f = fields(line)
            roots.append(dict(f, line=number))
        elif line.startswith("nvn.root_proofs "):
            f = fields(line)
            retained_roots[(f["source"], f["program"])] = dict(f, line=number)
        elif line.startswith("nvn.buffer_admission "):
            f = fields(line)
            retained_admission[(f["source"], f["program"])] = dict(f, line=number)
        elif line.startswith("video: picture progress "):
            video.append(dict(fields(line), line=number, preceding_hud_wall_ns=last_hud_wall_ns))
        if "queued CPU delta fragmentation exceeds" in line:
            errors["fragmentation_once_log"] += 1
        if "preparation failed" in line or "preparation FAILED" in line:
            errors["preparation_failure_lines"] += 1
        if re.search(r"panicked at|segmentation fault|\bDEVICE_LOST\b", line, re.I):
            errors["panic_or_device_lost_lines"] += 1
    anchor_ns = int(statistics.median(p["wall_ns"] - p["elapsed_ms"] * 1000000 for p in progress))
    hud = [dict(h, after_progress_anchor_s=(h["wall_ns"] - anchor_ns) / 1e9) for h in hud_raw]
    gpu = []
    telemetry = path / "gpu-telemetry.jsonl"
    if telemetry.exists():
        for line in telemetry.read_text().splitlines():
            f = json.loads(line)
            hwmon = f.get("hwmon", {})
            metrics = f.get("gpu_metrics", {})
            gpu.append({"after_runner_present_s": f["after_present_seconds"],
                        "after_progress_anchor_s": (f["wall_ns"] - anchor_ns) / 1e9,
                        "busy_percent": f.get("gpu_busy_percent"),
                        "mem_busy_percent": f.get("mem_busy_percent"),
                        "power_w": hwmon.get("power1_average", 0) / 1e6,
                        "gfx_mhz": hwmon.get("freq1_input", 0) / 1e6,
                        "throttle_status_asic": metrics.get("throttle_status_asic"),
                        "indep_throttle_status": metrics.get("indep_throttle_status")})
    windows = {}
    for lo, hi in [(10, 15), (15, 20), (20, 25), (25, 30), (20, 30), (20, 28)]:
        name = f"{lo}_{hi}"
        left = min(progress, key=lambda p: abs(p["elapsed_ms"] - lo * 1000))
        right = min(progress, key=lambda p: abs(p["elapsed_ms"] - hi * 1000))
        duration = (right["elapsed_ms"] - left["elapsed_ms"]) / 1000
        slope = ({"elapsed_seconds": duration,
                  "from_elapsed_ms": left["elapsed_ms"], "to_elapsed_ms": right["elapsed_ms"],
                  "displayed_delta": right["displayed"] - left["displayed"],
                  "not_displayed_delta": right["not_displayed"] - left["not_displayed"],
                  "displayed_fps": (right["displayed"] - left["displayed"]) / duration}
                 if duration else None)
        hs = [h for h in hud if lo <= h["after_progress_anchor_s"] < hi]
        gs = [g for g in gpu if lo <= g["after_progress_anchor_s"] < hi]
        ps = [p for p in phases if p["first_elapsed_ms"] >= lo * 1000
              and p["last_elapsed_ms"] < hi * 1000]
        merged = {}
        for p in ps:
            entry = merged.setdefault(p["kind"], {"calls": 0, "wall_us": 0, "phases_wall_us": collections.Counter()})
            entry["calls"] += p["calls"]
            entry["wall_us"] += p["total_wall_us"]
            entry["phases_wall_us"].update(p["phases_wall_us"])
        for entry in merged.values():
            entry["mean_us_per_call"] = entry["wall_us"] / entry["calls"]
        windows[name] = {"nearest_progress_slope": slope,
                         "hud": {k: stats(h[k] for h in hs) for k in ("guest_fps", "movie_fps")},
                         "gpu": {k: stats(g[k] for g in gs) for k in ("busy_percent", "mem_busy_percent", "power_w", "gfx_mhz")},
                         "phases": merged}
    total_phases = {}
    for p in phases:
        entry = total_phases.setdefault(p["kind"], {"calls": 0, "wall_us": 0, "phases_wall_us": collections.Counter()})
        entry["calls"] += p["calls"]
        entry["wall_us"] += p["total_wall_us"]
        entry["phases_wall_us"].update(p["phases_wall_us"])
    return {"run": str(path), "source_revision": run["revision"],
            "host_sha256": run["executable"]["sha256"], "native_code": run.get("native_code"),
            "result": json_file(path / "result.json"),
            "display_validation": json_file(path / "display-validation.json"),
            "timing_anchor_wall_ns": anchor_ns, "progress": progress, "hud": hud,
            "gpu": gpu, "windows": windows, "phases": phases, "total_phases": total_phases,
            "root_proofs_current": roots, "last_worst_root_proofs_by_program": list(retained_roots.values()),
            "last_worst_buffer_admission_by_program": list(retained_admission.values()),
            "video_progress": video, "marker_counts": dict(errors),
            "checkpoints": [json.loads(s) for s in (path / "checkpoints.jsonl").read_text().splitlines()],
            "cgroup_sampled_peak": json_file(path / "cgroup-memory-sampled-peak.json")}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("first", type=Path)
    parser.add_argument("second", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    first, second = analyse(args.first), analyse(args.second)
    comparison = {}
    for name in first["windows"]:
        a = first["windows"][name]["nearest_progress_slope"]["displayed_fps"]
        b = second["windows"][name]["nearest_progress_slope"]["displayed_fps"]
        comparison[name] = {"first_displayed_fps": a, "second_displayed_fps": b,
                            "change_percent": 100 * (b / a - 1)}
    out = {"method": {"timing": "Normal runs, aligned to replay-progress elapsed time. GPU and HUD wall timestamps are translated using the median progress origin.",
                      "slope": "Exact displayed counter difference at closest available endpoints. 20_28 uses the nearest 30s endpoint and is not an 8s slope.",
                      "limits": "One run per source. Workload advances faster in the second run. Equal elapsed windows and per-call costs do not guarantee identical scene or call mix. Replay phase walls are nested and must not be added. Device telemetry is not process exclusive. Worst retained admission sums overlap and are not executed-byte or traffic counts.",
                      "scopes": "No new launches, profiling, synthetic workloads or measurements. Reads existing files only."},
           "comparison": comparison, "firstpass": first, "pass2": second}
    args.output.write_text(json.dumps(out, indent=2) + "\n")
    print(json.dumps({"output": str(args.output), "comparison": comparison,
                      "first_total_phases": first["total_phases"], "second_total_phases": second["total_phases"]}, separators=(",", ":")))


if __name__ == "__main__":
    main()
