"""Compare real source-labelled GPU intervals inside the single DPM window."""
import collections
import json
import re
import statistics


def summary(out):
    path = out / "gpu-dpm-comparison.json"
    if not path.exists():
        return []
    meta = json.loads(path.read_text())
    phases = {p["name"]: p for p in meta["phases"] if "end_wall_ns" in p}
    lines = [f"GPU DPM comparison state={meta['state']} original={meta['original']} restored={meta.get('restored')} error={meta.get('error')}; stock modes only; raw gpu-dpm-comparison.json"]
    if set(phases) != {"auto", "profile_peak"}:
        return lines + ["GPU DPM comparison incomplete: both measured phases are required; no governor conclusion"]
    rows_path = out / "gpu-telemetry.jsonl"
    rows = [json.loads(line) for line in rows_path.read_text().splitlines()] if rows_path.exists() else []
    sensors = {}
    samples = {name: collections.defaultdict(list) for name in phases}
    for name, phase in phases.items():
        end = min(phase["end_wall_ns"], meta["deadline_wall_ns"])
        sensors[name] = [r for r in rows if phase["begin_wall_ns"] <= r["wall_ns"] < end
                         and r.get("performance_level") == name]
        clocks = [r["gpu_metrics"]["current_gfxclk_mhz"] for r in sensors[name]
                  if r["gpu_metrics"].get("current_gfxclk_mhz") is not None]
        watts = [r["gpu_metrics"]["average_socket_power_w"] for r in sensors[name]
                 if r["gpu_metrics"].get("average_socket_power_w") is not None]
        lines.append(f"GPU DPM phase={name} seconds={(end-phase['begin_wall_ns'])/1e9:.3f} sensors={len(sensors[name])} gfx_mhz_median={statistics.median(clocks) if clocks else None} socket_W_median={statistics.median(watts) if watts else None}")
    profile = out / "game.err"
    pattern = re.compile(r"^vk.operation_profile sample=\d+ (.*?) gpu_ns=(\d+).*?record_wall_ns=(\d+) resolve_wall_ns=(\d+)")
    if profile.exists():
        with profile.open() as stream:
            for line in stream:
                match = pattern.search(line)
                if not match:
                    continue
                label, gpu_ns, recorded, resolved = match.groups()
                recorded, resolved = int(recorded), int(resolved)
                for name, phase in phases.items():
                    # The entire recording-to-completion bracket is inside one
                    # settled mode; never assign a queued draw across a switch.
                    if phase["begin_wall_ns"] + 1_000_000_000 <= recorded <= resolved <= min(phase["end_wall_ns"], meta["deadline_wall_ns"]) - 200_000_000:
                        samples[name][label].append((int(gpu_ns) / 1e6, (recorded + resolved) // 2))
    matched = set(samples["auto"]) & set(samples["profile_peak"])
    matched = [label for label in matched if min(len(samples[n][label]) for n in phases) >= 2]
    matched.sort(key=lambda label: statistics.median(v[0] for v in samples["auto"][label]), reverse=True)
    if not matched:
        lines.append("GPU DPM no same-source/geometry label has >=2 fully enclosed GPU intervals in BOTH modes; comparison inconclusive")
    for label in matched[:4]:
        parts = []
        medians = {}
        for name in ("auto", "profile_peak"):
            values = samples[name][label]
            medians[name] = statistics.median(v[0] for v in values)
            pairs = []
            for _, wall in values:
                nearest = min(sensors[name], key=lambda row: abs(row["wall_ns"] - wall), default=None)
                if nearest and abs(nearest["wall_ns"] - wall) <= 1_000_000_000:
                    clock = nearest["gpu_metrics"].get("current_gfxclk_mhz")
                    if clock is not None:
                        pairs.append((clock, abs(nearest["wall_ns"] - wall) / 1e6))
            parts.append(f"{name}:n={len(values)},gpu_ms_median={medians[name]:.4f},nearby_clock_mhz_median={statistics.median(p[0] for p in pairs) if pairs else None},sensor_gap_ms_max={max((p[1] for p in pairs), default=None)}")
        ratio = medians["auto"] / medians["profile_peak"] if medians["profile_peak"] else None
        lines.append(f"GPU DPM matched {label} {'; '.join(parts)} auto_over_peak={ratio}")
    lines.append("GPU DPM sequential same-run source matches are not identical guest data; clocks are nearby device-wide sensors, not per-dispatch readings; inspect phase boundaries and source counts before attribution")
    return lines
