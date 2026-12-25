"""One run's headline numbers, the verdict text, and baseline comparison."""
from __future__ import annotations

import json
import math
from pathlib import Path
import re
import statistics

import zelda_trace

ROOT = Path(__file__).resolve().parents[1]
DIAGNOSTICS = ROOT / "build/diagnostics"
RUN = re.compile(r"\d{8}T\d{6}\.\d{6}Z-(performance|load|play)")
BASELINE = "zelda baseline"
TARGET_MS = 1000 / 60
SETTLE_S = 8.0          # after the pan (or visual return) before steady state counts
PROFILE_GUARD_S = (1.0, 3.0)


def read_json(path):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return None


def jsonl(path):
    if not path.is_file():
        return []
    rows = []
    for line in path.read_text(errors="replace").splitlines():
        if line.startswith("{"):
            try:
                rows.append(json.loads(line))
            except ValueError:
                pass
    return rows


# ---------------------------------------------------------------- run discovery

def runs(kind="performance"):
    if not DIAGNOSTICS.is_dir():
        return []
    found = [p for p in DIAGNOSTICS.iterdir()
             if p.is_dir() and not p.is_symlink() and RUN.fullmatch(p.name)
             and (kind is None or p.name.endswith("-" + kind))]
    return sorted(found, key=lambda p: p.name)


def baseline():
    pinned = [p for p in runs(None) if (p / ".keep").is_file()
              and (p / ".keep").read_text(errors="replace").strip() == BASELINE]
    return pinned[-1] if pinned else None


def resolve(value=None, *, default="latest"):
    if value is None:
        value = default
    if value == "baseline":
        found = baseline()
        if found is None:
            raise SystemExit("no pinned baseline; run `zelda pin [RUN]`")
        return found
    if value == "latest":
        finished = [p for p in runs() if (p / "result.json").is_file()]
        if not finished:
            raise SystemExit(f"no finished performance runs under {DIAGNOSTICS}")
        return finished[-1]
    path = Path(value)
    if path.is_dir():
        return path.resolve()
    matches = [p for p in runs(None) if p.name.startswith(value)]
    if len(matches) == 1:
        return matches[0]
    raise SystemExit(f"run not found or ambiguous: {value}")


def pin(run):
    previous = baseline()
    if previous is not None and previous != run:
        (previous / ".keep").unlink(missing_ok=True)
    (run / ".keep").write_text(BASELINE + "\n")
    return previous


# ---------------------------------------------------------------- sources

def game_log(run):
    counter, origin = [], None
    stats = dict(gpl="", bos=None, cap_hit=False, live_pso=0, artifact=0, driver=0, event_wait=0, unimplemented=0)
    path = run / "game.err"
    if not path.is_file():
        return counter, origin, stats
    with path.open(errors="replace") as stream:
        for line in stream:
            if "present.counter:" in line:
                match = re.search(r"frames=(\d+) last_present_ns=(\d+)", line)
                if match and int(match[2]):
                    counter.append((int(match[1]), int(match[2])))
            elif line.startswith("present.times:"):
                times = stats.setdefault("present_times", [])
                try:
                    header, values = line.split(" ns=", 1)
                    frames = int(header.split("frames=")[1])
                    batch = json.loads(values)
                    if not isinstance(batch, list) or not all(type(t) is int for t in batch):
                        raise ValueError
                    times.extend(batch)
                    if len(times) != frames or (frames and counter[-1] != (frames, times[-1])):
                        raise ValueError
                except (ValueError, IndexError):
                    stats["bad_times"] = True
            elif origin is None and "present.clock_bridge:" in line:
                match = re.search(r"private_ns=(\d+) monotonic_before_ns=(\d+)", line)
                if match:
                    origin = int(match[2]) - int(match[1])
            elif line.startswith("nvn.window interval=") and "uncapped=" in line:
                stats["pacing"] = "uncapped" if "uncapped=true" in line else "guest-paced"
            elif "nvn.gpl_stats" in line:
                stats["gpl"] = line.strip()
            elif "nvn.host_import:" in line:
                match = re.search(r"live_dmabuf_bos=(\d+)", line)
                if match:
                    stats["bos"] = int(match[1])
                stats["cap_hit"] |= "BO cap (" in line
            elif "native.live_graphics_pso" in line:
                stats["live_pso"] += 1
            elif "native.artifact_compile" in line or "render: translated a shader during a draw" in line:
                stats["artifact"] += 1
            elif "compiler.driver" in line:
                stats["driver"] += 1
            elif "nvn.event_wait" in line:
                stats["event_wait"] += 1
            elif "nvn.unimplemented" in line:
                stats["unimplemented"] += 1
    gpl = {k: int(v) for k, v in re.findall(r"\b([a-z_]+)=(\d+)", stats["gpl"])}
    stats["stage_compiles"] = gpl.get("stage_compiles")
    return counter, origin, stats


def longest_stall(counter):
    """(seconds, frame) of the longest run of identical 1 Hz present counters."""
    best, run = None, 0
    for previous, current in zip(counter, counter[1:]):
        run = run + 1 if current[0] == previous[0] else 0
        if run and (best is None or run > best[0]):
            best = (run, current[0])
    return best


def frames_at(counter, ns):
    """Presented-frame count at a monotonic instant, interpolated from the 1 Hz counter."""
    for (f0, t0), (f1, t1) in zip(counter, counter[1:]):
        if t0 <= ns <= t1:
            return f0 + (f1 - f0) * (ns - t0) / max(1, t1 - t0)
    return None


def thread_names(run, trace):
    names = {}
    maps = read_json(run / "cpu-profile-private/maps-at-trigger-private.json") or {}
    for thread in (maps.get("thread_snapshot") or {}).get("threads", []):
        if "tid" in thread and "name" in thread:
            names[int(thread["tid"])] = thread["name"]
    if trace is not None:
        names.update(trace.threads)
    return names


# ---------------------------------------------------------------- summary

def summarize(run: Path) -> dict:
    manifest = read_json(run / "run.json") or {}
    sync = read_json(run / "cpu-profile-private/synchronization.json") or {}
    checkpoints = jsonl(run / "checkpoints.jsonl")
    inputs = jsonl(run / "input.log")
    counter, origin, log = game_log(run)
    warnings = []
    s = dict(run=str(run), name=run.name, warnings=warnings)

    flags = {k: v for k, v in (manifest.get("flags") or {}).items() if "/" not in str(v)}
    # Report the loaded host's policy, not just the launcher's request.
    flags.pop("ZELDA_UNCAPPED_PRESENT", None)
    s["config"] = dict(
        revision=(manifest.get("revision") or "")[:10], dirty=bool((manifest.get("dirty") or "").strip()),
        display=manifest.get("display"), pan_requested=manifest.get("camera_pan_360") is not None,
        seconds=manifest.get("seconds"), host_sha=(manifest.get("executable") or {}).get("sha256", "")[:12],
        pacing=log.get("pacing", "unreported"), flags=flags)

    # Runner elapsed -> monotonic, anchored on the receipt that carries both.
    anchor = next((c for c in checkpoints if "monotonic_ns" in c and "elapsed" in c), None)
    to_mono = (lambda e: anchor["monotonic_ns"] + (e - anchor["elapsed"]) * 1e9) if anchor else None
    visual = next((c for c in checkpoints if c.get("stage") == "post-input-visual-return"), None)
    pan = [i for i in inputs if i.get("action") == "camera-pan-360"]
    pan_start = next((i["monotonic_ns"] for i in pan if i.get("phase") == "start"), None)
    pan_end = next((i["monotonic_ns"] for i in pan if i.get("phase") == "end"), None)
    s["pan"] = dict(executed=pan_end is not None,
                    seconds=(pan_end - pan_start) / 1e9 if pan_start and pan_end else None)
    if s["config"]["pan_requested"] and not s["pan"]["executed"]:
        warnings.append("--pan-360 requested but never executed (static camera)")

    # Clean steady window: after load+pan settle, before any profiler/trace window.
    mono = [(f, origin + t) for f, t in counter] if origin is not None else []
    window = None
    if mono and visual and to_mono:
        start = max(to_mono(visual["elapsed"]), pan_end or 0) + SETTLE_S * 1e9
        end = mono[-1][1]
        if sync.get("sample_begin_ns"):
            before = sync["sample_begin_ns"] - PROFILE_GUARD_S[0] * 1e9
            after = (sync.get("sample_end_ns") or end) + PROFILE_GUARD_S[1] * 1e9
            if before - start >= end - after:
                end = min(end, before)
            else:
                start = max(start, after)
        if end - start >= 10e9:
            window = (start, end)
    if window is None:
        warnings.append("no clean steady window (missing visual return, clock bridge or too short)")
    s["fps"] = fps_stats(mono, window)
    s["frame_ms"] = 1000 / s["fps"]["mean"] if s["fps"].get("mean") else None
    if "present_times" in log and mono:
        times = log["present_times"]
        if (log.get("bad_times") or len(times) != mono[-1][0]
                or any(b <= a for a, b in zip(times, times[1:]))):
            warnings.append("incomplete or inconsistent present timestamps; pacing unavailable")
        else:
            presents = [origin + t for t in times]
            if window:
                s["pacing"] = pacing_stats(presents, *window)
            if pan_start and pan_end:
                s["pan"]["pacing"] = pacing_stats(presents, pan_start, pan_end)

    s["gpu"] = gpu_stats(run, mono, window, warnings)
    s["memory"] = memory_stats(run)
    s["compiles"] = dict(stage=log["stage_compiles"], live_pso=log["live_pso"], artifact=log["artifact"],
                         driver=log["driver"])
    s["compiles"]["live_total"] = sum(v or 0 for v in s["compiles"].values())
    s["bos"] = dict(live=log["bos"], cap_hit=log["cap_hit"])
    s["unimplemented"] = log["unimplemented"]
    s["event_wait"] = log["event_wait"]
    stall = longest_stall(counter)
    if stall and stall[0] >= 5:
        warnings.append(f"guest presents STALLED {stall[0]} s at frame {stall[1]} (hang or blocking compile; see game.err near it)")
    if s["compiles"]["live_total"]:
        warnings.append(f"{s['compiles']['live_total']} live compiles during the run")
    if log["unimplemented"]:
        warnings.append(f"{log['unimplemented']} unimplemented NVN procedure hits")
    if log["cap_hit"]:
        warnings.append("DMA-BUF BO cap hit")

    trace = zelda_trace.load(run)
    names = thread_names(run, trace)
    s["cpu"] = cpu_stats(run, sync, mono, names)
    if trace is not None:
        warnings.extend(trace.problems())
        s["trace"] = zelda_trace.frame_summary(zelda_trace.frames(trace))
        s["trace"]["schema"] = trace.version
    s["bound"] = bound(s)
    result = read_json(run / "result.json") or {}
    s["run_status"] = result.get("status", "unfinished")
    failures = []
    if s["run_status"] != "ended":
        failures.append(f"run {s['run_status']}")
    failures += [w for w in warnings if "STALLED" in w]
    if not s["fps"]:
        failures.append("no clean steady window")
    s["result"] = "FAILED" if failures else "DEGRADED" if warnings else "OK"
    s["reasons"] = failures or warnings
    windows = sorted(run.glob("window-*.webp"), key=lambda p: int(re.search(r"(\d+)", p.stem)[1]))
    s["screenshot"] = str(windows[-1]) if windows else None
    return s


def fps_stats(mono, window):
    if not window:
        return {}
    lo, hi = window
    points = [(f, t) for f, t in mono if lo <= t <= hi]
    if len(points) < 3:
        return {}
    per_s = [(f1 - f0) / ((t1 - t0) / 1e9) for (f0, t0), (f1, t1) in zip(points, points[1:]) if t1 > t0]
    mean = (points[-1][0] - points[0][0]) / ((points[-1][1] - points[0][1]) / 1e9)
    buckets = [statistics.fmean(per_s[i:i + 5]) for i in range(0, len(per_s) - 4, 5)]
    se = statistics.stdev(buckets) / math.sqrt(len(buckets)) if len(buckets) > 1 else None
    ordered = sorted(per_s)
    return dict(mean=mean, median=ordered[len(ordered) // 2], p10=ordered[int(len(ordered) * 0.1)],
                min=ordered[0], seconds=(points[-1][1] - points[0][1]) / 1e9, se=se,
                window_ns=[int(lo), int(hi)])


def pacing_stats(presents, lo, hi):
    """Complete guest WSI intervals inside the window, not scanout or 1 Hz samples."""
    gaps = sorted((b - a) / 1e6 for a, b in zip(presents, presents[1:]) if lo <= a and b <= hi)
    if not gaps:
        return {}
    n = len(gaps)
    return dict(intervals=n, fps=1000 * n / sum(gaps), p50_ms=gaps[n // 2],
                p95_ms=gaps[math.ceil(n * .95) - 1], p99_ms=gaps[math.ceil(n * .99) - 1],
                max_ms=gaps[-1], over_budget=sum(g > TARGET_MS for g in gaps),
                over_18ms=sum(g > 18 for g in gaps), over_25ms=sum(g > 25 for g in gaps))


def gpu_stats(run, mono, window, warnings):
    samples = jsonl(run / "gpu-samples.jsonl")
    if window and samples:
        inside = [x for x in samples if window[0] <= x["monotonic_ns"] <= window[1]]
        if len(inside) >= 2:
            a, b = inside[0], inside[-1]
            seconds = (b["monotonic_ns"] - a["monotonic_ns"]) / 1e9
            fa, fb = frames_at(mono, a["monotonic_ns"]), frames_at(mono, b["monotonic_ns"])
            frames = (fb - fa) if fa is not None and fb is not None else None
            out = dict(source="gpu-samples", util=(b["gfx_ns"] - a["gfx_ns"]) / 1e9 / seconds,
                       compute_util=(b["compute_ns"] - a["compute_ns"]) / 1e9 / seconds)
            if frames:
                out["busy_ms_f"] = (b["gfx_ns"] - a["gfx_ns"]) / 1e6 / frames
                out["compute_ms_f"] = (b["compute_ns"] - a["compute_ns"]) / 1e6 / frames
            for key in ("mclk_mhz", "sclk_mhz"):
                readings = [x[key] for x in inside if key in x]
                if readings:
                    out[key] = statistics.median(readings)
            return out
    warnings.append("GPU busy from sparse screenshot fdinfo (pre-zelda run): window differs from FPS window")
    shots = sorted(run.glob("window-*.json"), key=lambda p: int(re.search(r"(\d+)", p.stem)[1]))
    totals = [(read_json(p) or {}, drm_totals((read_json(p) or {}).get("memory", {}))) for p in shots]
    totals = [(d, t) for d, t in totals if t.get("gfx_ns")]
    if len(totals) < 2:
        return {}
    (da, ta), (db, tb) = totals[-2], totals[-1]
    seconds = db["elapsed"] - da["elapsed"]
    return dict(source="screenshots", util=(tb["gfx_ns"] - ta["gfx_ns"]) / 1e9 / seconds) if seconds > 0 else {}


def drm_totals(memory):
    out = dict(gfx_ns=0, compute_ns=0, vram_kib=0, gtt_kib=0)
    for fields in (memory.get("drm") or {}).values():
        for key, name in (("gfx_ns", "drm-engine-gfx"), ("compute_ns", "drm-engine-compute")):
            value = fields.get(name, "0").split()[0]
            out[key] += int(value) if value.isdigit() else 0
        for key, name in (("vram_kib", "drm-memory-vram"), ("gtt_kib", "drm-memory-gtt")):
            value = fields.get(name, "0").split()[0]
            out[key] += int(value) if value.isdigit() else 0
    return out


def memory_stats(run):
    samples = jsonl(run / "gpu-samples.jsonl")
    if samples:
        return dict(vram_gib=max(x["vram_kib"] for x in samples) / 2**20,
                    gtt_gib=max(x["gtt_kib"] for x in samples) / 2**20,
                    rss_peak_gib=max(x.get("hwm_kib", 0) for x in samples) / 2**20)
    shots = sorted(run.glob("window-*.json"), key=lambda p: int(re.search(r"(\d+)", p.stem)[1]))
    if not shots:
        return {}
    memory = (read_json(shots[-1]) or {}).get("memory", {})
    totals = drm_totals(memory)
    hwm = (memory.get("process") or {}).get("VmHWM", "0 kB").split()[0]
    return dict(vram_gib=totals["vram_kib"] / 2**20, gtt_gib=totals["gtt_kib"] / 2**20,
                rss_peak_gib=int(hwm) / 2**20 if hwm.isdigit() else None)


def sample_hz(sync):
    command = ((sync.get("recordings") or {}).get("perf") or {}).get("command") or []
    return float(command[command.index("-F") + 1]) if "-F" in command else None


def cpu_stats(run, sync, mono, names):
    samples = zelda_trace.ips(run)
    hz = sample_hz(sync)
    begin, end = sync.get("sample_begin_ns"), sync.get("sample_end_ns")
    if not samples or not hz or not begin or not end:
        return {}
    fa, fb = frames_at(mono, begin), frames_at(mono, end)
    frames = (fb - fa) if fa is not None and fb is not None and fb > fa else None
    seconds = (end - begin) / 1e9
    per_thread, per_role, leaves, role_leaves = {}, {}, {}, {}
    for _, tid, sym, dso in samples:
        name = names.get(tid, f"tid:{tid}")
        group = zelda_trace.role(name)
        per_thread[(tid, name)] = per_thread.get((tid, name), 0) + 1
        per_role[group] = per_role.get(group, 0) + 1
        label = "guest:" + sym if sym.startswith("cg_core_") else f"{sym} ({dso})"
        leaves.setdefault(name, {}).setdefault(label, 0)
        leaves[name][label] += 1
        role_leaves.setdefault(group, {}).setdefault(label, 0)
        role_leaves[group][label] += 1
    scale = (1000 / hz / frames) if frames else None

    def ms(count):
        return count * scale if scale else None

    threads = sorted(per_thread.items(), key=lambda kv: -kv[1])
    out = dict(hz=hz, seconds=seconds, frames=frames, profiled_fps=frames / seconds if frames else None,
               threads=[dict(tid=tid, name=name, ms_f=ms(n), util=n / hz / seconds) for (tid, name), n in threads[:10]],
               roles={r: ms(n) for r, n in sorted(per_role.items(), key=lambda kv: -kv[1])[:8]},
               role_samples=dict(per_role),
               leaves={})
    for (tid, name), _ in threads[:3]:
        top = sorted(leaves[name].items(), key=lambda kv: -kv[1])[:10]
        out["leaves"][name] = [(label, ms(n)) for label, n in top]
    # Wider per-role tables let compare see a symbol fall out of anyone's top list.
    out["role_leaves"] = {group: {label: ms(n) for label, n in sorted(table.items(), key=lambda kv: -kv[1])[:60]}
                          for group, table in role_leaves.items() if group in out["roles"]}
    guest = sum(n for (_, name), n in per_thread.items() if name.startswith("guest-"))
    lifted = sum(1 for _, tid, sym, _ in samples if sym.startswith("cg_core_"))
    out["guest_lifted_share"] = lifted / guest if guest else None
    return out


def bound(s):
    frame = s.get("frame_ms")
    if not frame:
        return "unknown"
    busy = (s.get("gpu") or {}).get("util")
    threads = (s.get("cpu") or {}).get("threads") or []
    top = threads[0] if threads else None
    if busy is not None and busy >= 0.9:
        return f"GPU-bound (gfx {busy:.0%} busy)"
    if top and top["util"] >= 0.85:
        return f"CPU-bound on {top['name']} ({top['util']:.0%} of its time on-CPU)"
    parts = []
    if busy is not None:
        parts.append(f"GPU {busy:.0%} busy")
    if top:
        parts.append(f"busiest thread {top['name']} {top['util']:.0%}")
    return "neither saturated (" + ", ".join(parts) + "): serialisation/latency between CPU and GPU"


# ---------------------------------------------------------------- text

def fmt(value, spec=".1f", none="n/a"):
    return none if value is None else format(value, spec)


def verdict_text(s):
    c, f, g, m = s["config"], s["fps"], s.get("gpu") or {}, s.get("memory") or {}
    head = f"RESULT {s['result']}" + (": " + "; ".join(s["reasons"]) if s["reasons"] else "")
    lines = [head, f"{s['name']}  rev {c['revision']}{' (dirty)' if c['dirty'] else ''}  {c['display']}  "
             f"pan {'yes' if s['pan']['executed'] else 'NO'}  {c['pacing']}  host {c['host_sha']}"]
    if f:
        noise = f" ±{2 * f['se']:.1f}" if f.get("se") else ""
        lines.append(f"FPS       {f['mean']:.2f}{noise} mean | median {f['median']:.1f} | p10 {f['p10']:.1f} | min {f['min']:.1f}"
                     f" | {f['seconds']:.0f}s clean window  -> {s['frame_ms']:.1f} ms/f (target {TARGET_MS:.1f})")
    else:
        lines.append("FPS       unavailable (no clean window)")
    for label, p in (("Steady", s.get("pacing")), ("Pan", s["pan"].get("pacing"))):
        if p:
            lines.append(f"{label:10s}{p['intervals']} intervals {p['fps']:.1f} fps | p50 {p['p50_ms']:.2f} "
                         f"p95 {p['p95_ms']:.2f} p99 {p['p99_ms']:.2f} max {p['max_ms']:.1f} ms"
                         f" | >18 ms {p['over_18ms']} | >25 ms {p['over_25ms']}")
    if g:
        lines.append(f"GPU       gfx {fmt(g.get('busy_ms_f'))} ms/f busy ({g['util']:.0%})"
                     + (f" | compute {fmt(g.get('compute_ms_f'), '.2f')} ms/f" if "compute_ms_f" in g else "")
                     + "".join(f" | {k} median {g[k + '_mhz']:.0f} MHz" for k in ("mclk", "sclk") if k + "_mhz" in g)
                     + f" | source {g['source']}")
    cpu = s.get("cpu") or {}
    if cpu:
        top = cpu["threads"][:4]
        lines.append("CPU       " + " | ".join(f"{t['name']} {fmt(t['ms_f'])} ms/f ({t['util']:.0%})" for t in top)
                     + f"   [user CPU, profiled window {fmt(cpu.get('profiled_fps'))} fps]")
        lines.append("Roles     " + " | ".join(f"{r} {fmt(v)}" for r, v in cpu["roles"].items()) + "  (ms/f)")
    lines.append(f"Bound     {s['bound']}")
    if m:
        lines.append(f"Memory    VRAM {fmt(m.get('vram_gib'), '.2f')} GiB | GTT {fmt(m.get('gtt_gib'), '.2f')} GiB"
                     f" | RSS peak {fmt(m.get('rss_peak_gib'), '.2f')} GiB")
    k = s["compiles"]
    lines.append(f"Compiles  {k['live_total']} live (stage {k['stage']} pso {k['live_pso']} artifact {k['artifact']}"
                 f" driver {k['driver']}) | BOs {s['bos']['live']} cap {'HIT' if s['bos']['cap_hit'] else 'ok'}"
                 f" | unimplemented NVN {s['unimplemented']}")
    t = s.get("trace")
    if t:
        gpu = (f" | nvn GPU busy {t['gpu_busy_ms_f']:.1f} idle {t['gpu_idle_ms_f']:.1f} ms/f"
               if "gpu_busy_ms_f" in t else "")
        lines.append(f"Trace     {t['frames']} frames {t['fps']:.1f} fps | p50 {t['p50_ms']:.1f} p90 {t['p90_ms']:.1f}"
                     f" max {t['max_ms']:.1f} ms{gpu} | {t['batches_f']:.1f} batches {t['draws_f']:.0f} draws /f")
        if t.get("waits_ms_f"):
            lines.append("Waits     " + " | ".join(f"{k} {v:.2f}" for k, v in t["waits_ms_f"].items()) + "  (ms/f, summed over threads)")
    if s.get("screenshot"):
        lines.append(f"Visual    {Path(s['screenshot']).name} (end of run)  -> zelda look")
    for warning in s["warnings"]:
        lines.append(f"WARNING   {warning}")
    if cpu.get("leaves"):
        lines.append("")
        for name, top in cpu["leaves"].items():
            lines.append(f"Hot leaves on {name} (ms/f):")
            for label, value in top[:8]:
                lines.append(f"  {fmt(value, '6.2f')}  {label[:110]}")
    return "\n".join(lines)


EXIT = dict(OK=0, DEGRADED=3, FAILED=1)


def exit_code(s):
    """0 clean measurement, 3 usable but flagged, 1 broken run or measurement."""
    return EXIT[s["result"]]


def write(run, s):
    (run / "summary.json").write_text(json.dumps(s, indent=1, default=str) + "\n")
    text = verdict_text(s)
    (run / "summary.txt").write_text(text + "\n")
    return text


# ---------------------------------------------------------------- compare

def mismatches(a, b):
    out = []
    ca, cb = a["config"], b["config"]
    for key in ("display", "pacing"):
        if ca.get(key) != cb.get(key):
            out.append(f"{key}: {ca.get(key)} vs {cb.get(key)}")
    if a["pan"]["executed"] != b["pan"]["executed"]:
        out.append(f"pan executed: {a['pan']['executed']} vs {b['pan']['executed']}")
    fa, fb = ca.get("flags", {}), cb.get("flags", {})
    for key in sorted(set(fa) | set(fb)):
        if fa.get(key) != fb.get(key):
            out.append(f"{key}: {fa.get(key)} vs {fb.get(key)}")
    return out


def compare_text(a, b, force=False):
    lines = [f"baseline  {a['name']}  rev {a['config']['revision']}",
             f"candidate {b['name']}  rev {b['config']['revision']}"]
    problems = mismatches(a, b)
    if problems:
        lines.append("CONFIG MISMATCH: " + "; ".join(problems))
        if not force:
            lines.insert(0, "RESULT NOT COMPARABLE: config mismatch (" + "; ".join(problems) + ")")
            return "\n".join(lines), False

    def row(label, va, vb, unit, better=None, noise=None, threshold=None):
        """Only metrics with a noise model or a declared threshold get a verdict word."""
        if va is None or vb is None:
            lines.append(f"  {label:24s} {fmt(va, '8.2f')} -> {fmt(vb, '8.2f')} {unit}")
            return
        diff = vb - va
        pct = 100 * diff / va if va else 0.0
        call = ""
        if better is not None and (noise is not None or threshold is not None):
            if (noise is not None and abs(diff) <= noise) or (threshold is not None and abs(pct) < threshold):
                call = f"within noise (±{noise:.2f})" if noise is not None else f"same (<{threshold:g}%)"
            else:
                call = "better" if (diff > 0) == (better == "higher") else "WORSE"
        lines.append(f"  {label:24s} {va:8.2f} -> {vb:8.2f} {unit:5s} {diff:+7.2f} ({pct:+5.1f}%)  {call}")

    fa, fb = a["fps"], b["fps"]
    noise = (2 * math.hypot(fa["se"], fb["se"])) if fa.get("se") and fb.get("se") else None
    if b["result"] == "FAILED" or a["result"] == "FAILED":
        lines.insert(0, "RESULT NOT COMPARABLE: " + ("candidate" if b["result"] == "FAILED" else "baseline")
                     + " run FAILED (" + "; ".join((b if b["result"] == "FAILED" else a)["reasons"]) + ")")
        return "\n".join(lines), False
    # The pan releases on a one-second heartbeat. Identical input settings can
    # leave the camera facing a different scene for the entire clean window.
    ta, tb = a.get("trace") or {}, b.get("trace") or {}
    if (a["pan"]["executed"] and b["pan"]["executed"]
            and "min_draws" in ta and "min_draws" in tb
            and max(ta["min_draws"], tb["min_draws"]) > min(ta["max_draws"], tb["max_draws"])):
        reason = (f"post-pan draws/frame do not overlap: {ta['min_draws']}–{ta['max_draws']} vs "
                  f"{tb['min_draws']}–{tb['max_draws']}. Check the camera with zelda look.")
        if not force:
            return "\n".join(["RESULT NOT COMPARABLE: " + reason, *lines]), False
        lines.append("WARNING  " + reason)
    if fa.get("mean") and fb.get("mean"):
        delta = fb["mean"] - fa["mean"]
        verdict = ("no significant FPS change" if noise is not None and abs(delta) <= noise
                   else "FPS better" if delta > 0 else "FPS WORSE")
        lines.insert(0, f"RESULT {verdict}: {fa['mean']:.2f} -> {fb['mean']:.2f} fps ({delta:+.2f}"
                     + (f", noise ±{noise:.2f})" if noise is not None else ", noise unknown)"))
    row("FPS (clean mean)", fa.get("mean"), fb.get("mean"), "fps", "higher", noise)
    row("FPS p10", fa.get("p10"), fb.get("p10"), "fps")
    frame_noise = (1000 * noise / (fa["mean"] * fb["mean"])) if noise and fa.get("mean") and fb.get("mean") else None
    row("frame time", a.get("frame_ms"), b.get("frame_ms"), "ms", "lower", frame_noise)
    ga, gb = a.get("gpu") or {}, b.get("gpu") or {}
    row("GPU gfx busy", ga.get("busy_ms_f"), gb.get("busy_ms_f"), "ms/f", "lower", threshold=3)
    row("GPU util", (ga.get("util") or 0) * 100 or None, (gb.get("util") or 0) * 100 or None, "%")
    for key in ("mclk", "sclk"):
        if key + "_mhz" in ga and key + "_mhz" in gb:
            row(f"GPU {key} median", ga[key + "_mhz"], gb[key + "_mhz"], "MHz")
    row("trace nvn GPU idle", ta.get("gpu_idle_ms_f"), tb.get("gpu_idle_ms_f"), "ms/f")
    row("trace p90 frame", ta.get("p90_ms"), tb.get("p90_ms"), "ms")
    row("batches / frame", ta.get("batches_f"), tb.get("batches_f"), "")
    row("draws / frame", ta.get("draws_f"), tb.get("draws_f"), "")
    ma, mb = a.get("memory") or {}, b.get("memory") or {}
    row("VRAM", ma.get("vram_gib"), mb.get("vram_gib"), "GiB", "lower", threshold=5)
    row("GTT", ma.get("gtt_gib"), mb.get("gtt_gib"), "GiB", "lower", threshold=5)
    row("RSS peak", ma.get("rss_peak_gib"), mb.get("rss_peak_gib"), "GiB", "lower", threshold=5)
    row("live compiles", a["compiles"]["live_total"], b["compiles"]["live_total"], "", "lower", noise=0)

    ca, cb = a.get("cpu") or {}, b.get("cpu") or {}
    ra, rb = ca.get("roles") or {}, cb.get("roles") or {}
    movers = sorted(set(ra) | set(rb), key=lambda r: -abs((rb.get(r) or 0) - (ra.get(r) or 0)))[:6]
    if movers:
        lines.append("CPU by thread role (user ms/f, profiled window; noise = 2 sigma sampling error):")
        na, nb = ca.get("role_samples") or {}, cb.get("role_samples") or {}
        for r in movers:
            noise = None
            if na.get(r) and nb.get(r) and ra.get(r) and rb.get(r):
                noise = 2 * math.hypot(ra[r] / math.sqrt(na[r]), rb[r] / math.sqrt(nb[r]))
            row(r, ra.get(r), rb.get(r), "ms/f", "lower", noise)
    la, lb = ca.get("role_leaves") or {}, cb.get("role_leaves") or {}
    pairs = []
    for group in set(la) & set(lb):
        for label in set(la[group]) | set(lb[group]):
            # A symbol outside a role's top 60 contributes less than its smallest listed entry.
            va, vb = la[group].get(label, 0.0), lb[group].get(label, 0.0)
            pairs.append((abs(vb - va), group, label, va, vb))
    if pairs:
        lines.append("Top CPU leaf movers (user ms/f, by thread role):")
        for _, group, label, va, vb in sorted(pairs, reverse=True)[:10]:
            lines.append(f"  {va:6.2f} -> {vb:6.2f}  {vb - va:+6.2f}  [{group}] {label[:90]}")
    for warning in b["warnings"]:
        lines.append(f"WARNING (candidate) {warning}")
    return "\n".join(lines), True
