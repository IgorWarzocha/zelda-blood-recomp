#!/usr/bin/env python3
"""Read the completed 60-second normal run and retain missing-counter limits."""
import argparse
import collections
import json
import re
from pathlib import Path

from compare_normal_candidates import analyse, stats


def slope(run, lo, hi):
    left = min(run["progress"], key=lambda p: abs(p["elapsed_ms"] - lo * 1000))
    right = min(run["progress"], key=lambda p: abs(p["elapsed_ms"] - hi * 1000))
    if abs(left["elapsed_ms"] - lo * 1000) > 250 or abs(right["elapsed_ms"] - hi * 1000) > 250:
        return {"available": False, "requested_from_s": lo, "requested_to_s": hi,
                "reason": "No cumulative presentation counter near an endpoint. No extrapolation from HUD rates."}
    elapsed = (right["elapsed_ms"] - left["elapsed_ms"]) / 1000
    return {"available": True, "from_ms": left["elapsed_ms"], "to_ms": right["elapsed_ms"],
            "displayed_delta": right["displayed"] - left["displayed"],
            "not_displayed_delta": right["not_displayed"] - left["not_displayed"],
            "displayed_fps": (right["displayed"] - left["displayed"]) / elapsed}


def window(run, lo, hi):
    hud = [h for h in run["hud"] if lo <= h["after_progress_anchor_s"] < hi]
    gpu = [g for g in run["gpu"] if lo <= g["after_progress_anchor_s"] < hi]
    phases = {}
    for row in run["phases"]:
        if row["first_elapsed_ms"] < lo * 1000 or row["last_elapsed_ms"] >= hi * 1000:
            continue
        item = phases.setdefault(row["kind"], {"calls": 0, "wall_us": 0, "phases_wall_us": collections.Counter()})
        item["calls"] += row["calls"]
        item["wall_us"] += row["total_wall_us"]
        item["phases_wall_us"].update(row["phases_wall_us"])
    for item in phases.values():
        item["mean_us_per_call"] = item["wall_us"] / item["calls"]
    return {"from_s": lo, "to_s": hi, "displayed_counter_slope": slope(run, lo, hi),
            "hud_rolling_two_second_rates": {key: stats(h[key] for h in hud) for key in ("guest_fps", "movie_fps")},
            "hud_samples": hud,
            "gpu_device_wide": {key: stats(g[key] for g in gpu) for key in ("busy_percent", "power_w", "gfx_mhz", "mem_busy_percent")},
            "emitted_phase_summaries": phases,
            "phase_summary_boundary": "Emitted summaries only. The 60s profile gate suppresses the final 55–60s bucket. Missing work is not zero."}


def pressure(path):
    result = {"cgroup": {}, "memory_samples": [], "cpu_capture": []}
    for name in ("first", "live", "exit"):
        data = json.loads((path / f"cgroup-memory-{name}.json").read_text())
        result["cgroup"][name] = {key: data.get(key) for key in ("captured_at", "elapsed_seconds")}
        result["cgroup"][name].update({key: data["cgroup"].get(key) for key in ("values", "counters", "cpu")})
    for source in path.glob("window-*.json"):
        data = json.loads(source.read_text())
        result["memory_samples"].append({"file": source.name, "runner_elapsed_s": data.get("elapsed"),
                                         "process": data.get("memory", {}).get("process", {})})
    result["memory_samples"].sort(key=lambda item: item["runner_elapsed_s"])
    lines = (path / "report-exit-cpu.txt").read_text().splitlines()
    for index, line in enumerate(lines):
        match = re.search(r"CPU cost capture elapsed_ms=(\d+) final=(true|false) native_threads=(\d+) thread_cpu_s=([\d.]+)", line)
        if match:
            result["cpu_capture"].append({"elapsed_ms": int(match[1]), "final": match[2] == "true",
                                          "native_threads": int(match[3]), "thread_cpu_s": float(match[4]),
                                          "source": line, "kind_summaries": lines[index + 1:index + 4]})
    result["limits"] = "Native CPU coverage excludes replay/completion workers. Cgroup CPU includes preparation and teardown. RSS and cgroup peak have different scopes. Overlapping callback scopes are not additive."
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--final", required=True, type=Path)
    parser.add_argument("--previous", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    final, previous = analyse(args.final), analyse(args.previous)
    late = [window(final, lo, lo + 5) for lo in range(30, 60, 5)]
    early = []
    for lo, hi in ((10, 15), (15, 20), (20, 25), (25, 30), (20, 30)):
        a, b = slope(previous, lo, hi), slope(final, lo, hi)
        early.append({"from_s": lo, "to_s": hi, "phase3": a, "final": b,
                      "observed_change_percent": 100 * (b["displayed_fps"] / a["displayed_fps"] - 1)})
    failures, informational = [], []
    for number, line in enumerate((args.final / "game.err").read_text(errors="replace").splitlines(), 1):
        if re.search(r"panicked at|segmentation fault|device[_ ]lost|out.of.memory|allocation.failed|fatal", line, re.I):
            record = {"line": number, "text": line}
            (informational if "device_lost_on_masked=false" in line else failures).append(record)
    observations = final["display_validation"]["observations"]
    known = [w["displayed_counter_slope"]["displayed_fps"] for w in late if w["displayed_counter_slope"]["available"]]
    result = {"final_run": final,
              "late_windows": late, "late_30_55": window(final, 30, 55), "late_30_60": window(final, 30, 60),
              "minimum_available_late_five_second_displayed_fps": min(known),
              "first30_comparison_to_phase3": early,
              "phase3_identity": {key: previous[key] for key in ("run", "source_revision", "host_sha256")},
              "focus_observations": len(observations),
              "all_focus_observations_clean": all(o["active_is_game"] and o["game"]["mapped"] and not o["game"]["hidden"] and all(m["dpmsStatus"] for m in o["monitors"]) for o in observations),
              "failure_markers": failures, "informational_matches_excluded": informational,
              "pressure": pressure(args.final),
              "acceptance_limits": ["No final60s cumulative counter exists. Exact cumulative display slope covers30–55s. The last5s is covered by separately identified rolling2s successful-present and movie HUD rates.",
                                    "No per-frame events were captured. This establishes throughput, not a pacing distribution or physical scanout timing.",
                                    "No forest gameplay or audio synchronisation acceptance. The earlier canonical publication conflict remains unresolved.",
                                    "One normal run per source. Faster progress changes the scene/call mix. The original baseline had a WSI visibility confound. Do not claim an isolated patch speedup."]}
    args.out.write_text(json.dumps(result, indent=2) + "\n")
    compact = {key: value for key, value in result.items() if key not in ("final_run", "late_30_55", "late_30_60", "late_windows", "pressure")}
    compact["identity"] = {key: final[key] for key in ("run", "source_revision", "host_sha256", "result")}
    compact["late_windows"] = [{key: value for key, value in row.items() if key not in ("emitted_phase_summaries", "phase_summary_boundary", "hud_samples")} for row in late]
    compact["late_30_55_displayed"] = slope(final, 30, 55)
    compact["late_30_60_hud"] = result["late_30_60"]["hud_rolling_two_second_rates"]
    compact["late_30_60_gpu"] = result["late_30_60"]["gpu_device_wide"]
    compact["pressure_exit"] = result["pressure"]["cgroup"]["exit"]
    compact["last_rss"] = result["pressure"]["memory_samples"][-1]
    compact["native_cpu_capture"] = result["pressure"]["cpu_capture"]
    small = args.out.with_name("final-normal-key-findings.json")
    small.write_text(json.dumps(compact, indent=2) + "\n")
    print(json.dumps({"output": str(args.out), "compact": str(small), "late_counter": compact["late_30_55_displayed"],
                      "late_hud": compact["late_30_60_hud"], "late_gpu": compact["late_30_60_gpu"],
                      "last_rss": compact["last_rss"], "memory_peak": compact["pressure_exit"]["values"]["memory.peak"]}))


if __name__ == "__main__":
    main()
