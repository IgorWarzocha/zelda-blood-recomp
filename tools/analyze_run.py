#!/usr/bin/env python3
"""One-shot performance analysis and A/B comparison for Zelda Forest captures.

Usage:
    python3 tools/analyze_run.py <run_dir> [--cpu] [--decode-unknown]
    python3 tools/analyze_run.py --compare <baseline_dir> <candidate_dir> [--cpu]
"""
from __future__ import annotations

import argparse
import collections
import json
import pathlib
import re
import subprocess
import sys


def load_window_fdinfo(run_dir: pathlib.Path) -> dict:
    """Extract GPU fdinfo deltas between first post-load window and latest window."""
    windows = sorted(
        run_dir.glob("window-*.json"),
        key=lambda p: int(re.search(r"window-(\d+)\.json$", p.name).group(1)),
    )
    if len(windows) < 2:
        return {}

    # Pick the post-input-visual-return window if recorded in checkpoints.jsonl
    first_win = None
    ck_path = run_dir / "checkpoints.jsonl"
    if ck_path.exists():
        for line in ck_path.read_text().splitlines():
            try:
                obj = json.loads(line)
            except Exception:
                continue
            if obj.get("stage") == "post-input-visual-return" or obj.get("checkpoint") == "post-input-visual-return":
                img = obj.get("image") or (obj.get("data") or {}).get("image")
                if img:
                    cand = run_dir / img.replace(".webp", ".json")
                    if cand.exists():
                        first_win = cand
    if first_win is None:
        first_win = windows[-2]
    last_win = windows[-1]
    if first_win == last_win:
        return {}

    def extract(path: pathlib.Path) -> tuple[float, dict[str, str]]:
        data = json.loads(path.read_text())
        out: dict[str, str] = {}

        def walk(o):
            if isinstance(o, dict):
                for k, v in o.items():
                    if any(x in str(k) for x in ("drm-engine-gfx", "drm-engine-compute", "drm-memory-", "drm-shared-")):
                        out[str(k)] = str(v)
                    walk(v)
            elif isinstance(o, list):
                for x in o:
                    walk(x)

        walk(data)
        return float(data.get("elapsed", 0.0)), out

    e0, d0 = extract(first_win)
    e1, d1 = extract(last_win)
    dt = e1 - e0
    if dt <= 0 or "drm-engine-gfx" not in d0 or "drm-engine-gfx" not in d1:
        return {}

    g0 = int(d0["drm-engine-gfx"].split()[0])
    g1 = int(d1["drm-engine-gfx"].split()[0])
    gfx_s = (g1 - g0) / 1e9
    return {
        "from": first_win.name,
        "to": last_win.name,
        "elapsed_s": dt,
        "gfx_s": gfx_s,
        "gfx_util": gfx_s / dt,
        "vram": d1.get("drm-memory-vram", "?"),
        "gtt": d1.get("drm-memory-gtt", "?"),
        "shared_gtt": d1.get("drm-shared-gtt", "?"),
    }


def parse_game_err(run_dir: pathlib.Path) -> dict:
    err_path = run_dir / "game.err"
    if not err_path.exists():
        return {}
    pcs: list[tuple[int, int]] = []
    host_imports: list[str] = []
    gpl_stats: list[str] = []
    event_waits = 0
    live_graphics_pso = 0
    artifact_compiles = 0
    artifact_compile_ms = 0.0
    compiler_driver = 0
    with err_path.open(errors="replace") as f:
        for line in f:
            if "present.counter:" in line:
                m = re.search(r"present\.counter: frames=(\d+) last_present_ns=(\d+)", line)
                if m:
                    pcs.append((int(m.group(1)), int(m.group(2))))
            elif "nvn.host_import:" in line:
                host_imports.append(line.strip())
            elif "nvn.gpl_stats" in line:
                gpl_stats.append(line.strip())
            elif "nvn.event_wait" in line:
                event_waits += 1
            elif "native.live_graphics_pso" in line:
                live_graphics_pso += 1
            elif "native.artifact_compile" in line:
                artifact_compiles += 1
                m = re.search(r"elapsed_ms=(\d+(?:\.\d+)?)", line)
                if m:
                    artifact_compile_ms += float(m.group(1))
            elif "compiler.driver" in line:
                compiler_driver += 1

    avg60 = 0.0
    last10 = 0.0
    buckets: list[float] = []
    if len(pcs) >= 2:
        t_end = pcs[-1][1]
        for s_off in range(70, 0, -10):
            b0, b1 = t_end - s_off * 10**9, t_end - (s_off - 10) * 10**9
            in_b = [p for p in pcs if b0 <= p[1] <= b1]
            if len(in_b) >= 2:
                dt = (in_b[-1][1] - in_b[0][1]) / 1e9
                if dt > 1.0:
                    buckets.append(round((in_b[-1][0] - in_b[0][0]) / dt, 2))
        steady = [p for p in pcs if p[1] >= t_end - 60 * 10**9]
        if len(steady) >= 2:
            dt = (steady[-1][1] - steady[0][1]) / 1e9
            if dt > 0:
                avg60 = (steady[-1][0] - steady[0][0]) / dt
        if buckets:
            last10 = buckets[-1]

    pan = None
    input_log = run_dir / "input.log"
    if input_log.exists():
        pan_start = pan_end = pan_frames = None
        for line in input_log.read_text(errors="replace").splitlines():
            if not line.startswith("{"):
                continue
            try:
                ev = json.loads(line)
            except json.JSONDecodeError:
                continue
            if ev.get("action") == "camera-pan-360":
                if ev.get("phase") == "start":
                    pan_start = ev.get("monotonic_ns")
                elif ev.get("phase") == "end":
                    pan_end = ev.get("monotonic_ns")
                    pan_frames = ev.get("frames")
        if pan_start is not None and pan_end is not None and pan_end > pan_start:
            dt = (pan_end - pan_start) / 1e9
            if isinstance(pan_frames, int) and pan_frames > 0 and dt > 0:
                pan = dict(fps=pan_frames / dt, frames=pan_frames, seconds=dt)

    last_gpl = gpl_stats[-1] if gpl_stats else ""
    gpl_fields = {k: int(v) for k, v in re.findall(r"\b([a-z_]+)=(\d+)", last_gpl)}

    last_bo = ""
    for line in reversed(host_imports):
        m = re.search(r"live_dmabuf_bos=(\S+)", line)
        if m:
            last_bo = m.group(1)
            break

    windows = sorted(
        run_dir.glob("window-*.webp"),
        key=lambda p: int(re.search(r"window-(\d+)\.webp$", p.name).group(1)),
    )

    return {
        "avg60_fps": avg60,
        "last10_fps": last10,
        "buckets": buckets,
        "pan": pan,
        "gpl_stats": last_gpl,
        "gpl_stage_compiles": gpl_fields.get("stage_compiles"),
        "gpl_cache_only_links": gpl_fields.get("cache_only_links"),
        "gpl_fast_links": gpl_fields.get("fast_links"),
        "gpl_stage_disk_hits": gpl_fields.get("stage_disk_hits"),
        "live_graphics_pso": live_graphics_pso,
        "artifact_compiles": artifact_compiles,
        "artifact_compile_ms": artifact_compile_ms,
        "compiler_driver": compiler_driver,
        "event_waits": event_waits,
        "live_dmabuf_bos": last_bo,
        "host_import_cap_hit": any("BO cap (" in l for l in host_imports),
        "latest_window": str(windows[-1]) if windows else "",
    }


def load_tid_names(run_dir: pathlib.Path) -> dict[str, str]:
    maps_path = run_dir / "cpu-profile-private" / "maps-at-trigger-private.json"
    if not maps_path.exists():
        return {}
    maps = json.loads(maps_path.read_text())
    return {
        str(t["tid"]): t["name"]
        for t in (maps.get("thread_snapshot") or {}).get("threads", [])
        if "tid" in t and "name" in t
    }


def parse_causal(run_dir: pathlib.Path, tid_names: dict[str, str]) -> dict:
    tsv = run_dir / "frame-causal.tsv"
    if not tsv.exists():
        return {}
    presents: list[int] = []
    spans: list[tuple[str, str, int, int, str]] = []
    active: dict[tuple[str, str], tuple[int, str, str]] = {}
    sdk_ns: collections.Counter[str] = collections.Counter()
    sdk_cnt: collections.Counter[str] = collections.Counter()
    ep_collapsed = ep_split = submits = copies = copied = unchanged = first_write = 0
    reg_snaps: list[tuple[int, int]] = []
    gpu_batch_rows: list[tuple[int, int, int, int, int, int, int]] = []
    recorded_work_rows: list[tuple[int, dict[str, int]]] = []

    with tsv.open() as f:
        for line in f:
            if line.startswith("#"):
                continue
            p = line.rstrip("\n").split("\t")
            if len(p) < 3:
                continue
            ts, tid, ev = int(p[0]), p[1], p[2]
            kv = p[3] if len(p) > 3 else ""
            if ev == "capture_start":
                m = re.search(r"completed_ns=(\d+)", kv)
                if m:
                    presents.append(int(m.group(1)))
            elif ev == "guest_present_complete":
                m = re.search(r"completed_ns=(\d+)", kv)
                presents.append(int(m.group(1)) if m else ts)
            elif ev == "span_begin":
                m = re.search(r"id=(\S+)\s+kind=(\S+)", kv)
                if m:
                    active[(tid, m.group(1))] = (ts, m.group(2), kv)
            elif ev == "span_end":
                m = re.search(r"id=(\S+)\s+kind=(\S+)", kv)
                if m:
                    rec = active.pop((tid, m.group(1)), None)
                    if rec:
                        spans.append((tid_names.get(tid, tid), rec[1], rec[0], ts, rec[2]))
            elif ev == "host_interval":
                m = re.search(r"kind=nvn_sdk\s+begin_ns=(\d+)\s+end_ns=(\d+)\s+name=(\S+)", kv)
                if m:
                    sdk_ns[m.group(3)] += int(m.group(2)) - int(m.group(1))
                    sdk_cnt[m.group(3)] += 1
            elif ev == "nvn_event_producer_point":
                m = re.search(r"batch=(\d+)\s+producer=(\d+)", kv)
                if m:
                    if m.group(1) == m.group(2):
                        ep_collapsed += 1
                    else:
                        ep_split += 1
            elif ev == "nvn_command_chain_submit":
                submits += 1
            elif ev == "nvn_input_bytes":
                for k in ("copied", "copies", "unchanged", "first_write_bytes"):
                    m = re.search(rf"{k}=(\d+)", kv)
                    if m:
                        v = int(m.group(1))
                        if k == "copied":
                            copied += v
                        elif k == "copies":
                            copies += v
                        elif k == "unchanged":
                            unchanged += v
                        elif k == "first_write_bytes":
                            first_write += v
            elif ev == "nvn_recording_owners":
                m = re.search(r"registry_calls=(\d+)\s+registry_waits=(\d+)", kv)
                if m:
                    reg_snaps.append((int(m.group(1)), int(m.group(2))))
            elif ev == "nvn_gpu_batch":
                fields = dict(re.findall(r"(\w+)=(\d+)", kv))
                if "batch" in fields and "gpu_ns" in fields:
                    gpu_batch_rows.append((
                        int(fields.get("submitted_ns", 0)) or ts,
                        int(fields["batch"]),
                        int(fields.get("timeline", 0)),
                        int(fields.get("cbs", 0)),
                        int(fields["gpu_ns"]),
                        int(fields.get("begin_gpu_ns", 0)),
                        int(fields.get("end_gpu_ns", 0)),
                    ))
            elif ev == "nvn_gpu_batch_timing":
                m = re.search(r"batch=(\d+).*?gpu_ns=(\d+)", kv)
                if m:
                    gpu_batch_rows.append((ts, int(m.group(1)), 0, 0, int(m.group(2)), 0, 0))
            elif ev == "nvn_recorded_work":
                fields = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", kv)}
                if fields:
                    recorded_work_rows.append((ts, fields))

    if len(presents) < 2:
        return {}
    t0, t1 = presents[0], presents[-1]
    n_f = len(presents) - 1
    win_ms = (t1 - t0) / 1e6

    q_ms: collections.Counter[str] = collections.Counter()
    q_cnt: collections.Counter[str] = collections.Counter()
    prep_ms: collections.Counter[str] = collections.Counter()
    prep_cnt: collections.Counter[str] = collections.Counter()
    for tn, k, s, e, kv in spans:
        cs, ce = max(s, t0), min(e, t1)
        if ce <= cs:
            continue
        if k in ("nvn_parallel_preparation_job", "nvn_input_plan_projection"):
            prep_ms[k] += (ce - cs) / 1e6 / n_f
            prep_cnt[k] += 1
        if tn != "nvn-queue-progr":
            continue
        if k == "nvn_host_park":
            key = "nvn_host_park(word=false)" if "word=false" in kv else "nvn_host_park(word=true)"
        elif k == "nvn_issue" and "input_operations=" in kv:
            key = "nvn_issue(submit)"
        else:
            key = k
        q_ms[key] += (ce - cs) / 1e6 / n_f
        q_cnt[key] += 1

    reg_delta = None
    if len(reg_snaps) >= 2:
        reg_delta = (
            (reg_snaps[-1][0] - reg_snaps[0][0]) / n_f,
            (reg_snaps[-1][1] - reg_snaps[0][1]) / n_f,
        )

    gpu_batch_summary = None
    win_gpu = [r for r in gpu_batch_rows if t0 <= r[0] <= t1] or gpu_batch_rows
    if win_gpu:
        total_gpu_ms_f = sum(r[4] for r in win_gpu) / 1e6 / n_f
        by_tl: dict[int, list[tuple[int, int]]] = collections.defaultdict(list)
        for _, _, tl, _, _, b_ns, e_ns in win_gpu:
            if e_ns > 0 or b_ns > 0:
                by_tl[tl].append((b_ns, e_ns))
        bubble_ns = 0
        for intervals in by_tl.values():
            intervals.sort()
            cur_end = intervals[0][1]
            for b_ns, e_ns in intervals[1:]:
                if b_ns > cur_end:
                    bubble_ns += b_ns - cur_end
                if e_ns > cur_end:
                    cur_end = e_ns
        top_batches = sorted(
            ((r[1], r[4] / 1e6, r[3]) for r in win_gpu),
            key=lambda x: -x[1],
        )[:6]
        gpu_batch_summary = {
            "count_f": len(win_gpu) / n_f,
            "busy_ms_f": total_gpu_ms_f,
            "bubble_ms_f": bubble_ns / 1e6 / n_f,
            "top": top_batches,
        }

    recorded_work = None
    win_rw = [f for ts_row, f in recorded_work_rows if t0 <= ts_row <= t1] or [
        f for _, f in recorded_work_rows
    ]
    if win_rw:
        agg: collections.Counter[str] = collections.Counter()
        for f in win_rw:
            for k, v in f.items():
                if k != "batch":
                    agg[k] += v
        recorded_work = {k: v / n_f for k, v in agg.items()}

    return {
        "frames": n_f,
        "traced_ms_f": win_ms / n_f,
        "traced_fps": 1000.0 * n_f / win_ms,
        "ep_collapsed": ep_collapsed,
        "ep_split": ep_split,
        "submits_f": submits / n_f,
        "copies": copies,
        "copied_mb_f": copied / (n_f * 1e6),
        "unchanged_mb_f": unchanged / (n_f * 1e6),
        "first_write_mb_f": first_write / (n_f * 1e6),
        "queue_ms": dict(q_ms),
        "queue_cnt_f": {k: v / n_f for k, v in q_cnt.items()},
        "prep_ms": dict(prep_ms),
        "prep_cnt_f": {k: v / n_f for k, v in prep_cnt.items()},
        "sdk_top": [(k, v / 1e6 / n_f, sdk_cnt[k] / n_f) for k, v in sdk_ns.most_common(8)],
        "reg_delta": reg_delta,
        "gpu_batches": gpu_batch_summary,
        "recorded_work": recorded_work,
    }


def load_objdump_syms(path: str) -> list[tuple[int, str]]:
    p = subprocess.run(["objdump", "-t", path], text=True, capture_output=True)
    syms: list[tuple[int, str]] = []
    for ln in p.stdout.splitlines():
        parts = ln.split()
        if len(parts) >= 5 and re.match(r"^[0-9a-f]{8,16}$", parts[0]) and ".text" in ln:
            addr = int(parts[0], 16)
            if addr > 0:
                syms.append((addr, parts[-1]))
    syms.sort()
    return syms


def sym_lookup(syms: list[tuple[int, str]], off: int) -> str | None:
    lo, hi = 0, len(syms) - 1
    best = None
    while lo <= hi:
        mid = (lo + hi) // 2
        if syms[mid][0] <= off:
            best = syms[mid][1]
            lo = mid + 1
        else:
            hi = mid - 1
    return best


def analyze_cpu(run_dir: pathlib.Path, tid_names: dict[str, str], decode_unknown: bool) -> None:
    samples_path = run_dir / "cpu-profile-private" / "samples.txt"
    if not samples_path.exists():
        print("  (no cpu-profile-private/samples.txt)")
        return

    role_tot: collections.Counter[str] = collections.Counter()
    role_leaf: dict[str, collections.Counter[str]] = collections.defaultdict(collections.Counter)
    role_incl: dict[str, collections.Counter[str]] = collections.defaultdict(collections.Counter)
    unk_dso_off: dict[str, collections.Counter[str]] = collections.defaultdict(collections.Counter)

    cur_tid = None
    st: list[str] = []

    def clean(fr: str) -> str:
        parts = fr.split(None, 1)
        s = parts[1] if len(parts) > 1 else fr
        m = re.search(r"\(([^)]+)\)$", s)
        dso = m.group(1).split("/")[-1].split("+")[0] if m else ""
        sym = re.sub(r"\s*\([^)]+\)$", "", s)
        return f"{sym[:82]} ({dso})"

    def flush(tid: str | None, stack: list[str]):
        if tid is None:
            return
        name = tid_names.get(tid, f"tid:{tid}")
        role = "nvn-record-*" if name.startswith("nvn-record") else ("guest-*" if name.startswith("guest-") else name)
        role_tot[role] += 1
        if not stack:
            role_leaf[role]["<empty-stack>"] += 1
            return
        leaf = stack[0]
        role_leaf[role][clean(leaf)] += 1
        if decode_unknown and "[unknown]" in leaf:
            m = re.search(r"\(([^+)]+)\+(0x[0-9a-f]+)\)$", leaf)
            if m:
                unk_dso_off[m.group(1)][m.group(2)] += 1
        seen: set[str] = set()
        for fr in stack:
            c = clean(fr)
            if c not in seen:
                seen.add(c)
                role_incl[role][c] += 1

    with samples_path.open() as f:
        for line in f:
            if not line.strip():
                flush(cur_tid, st)
                cur_tid = None
                st = []
                continue
            if not line.startswith("\t"):
                flush(cur_tid, st)
                m = re.match(r"^\s*(\d+)\s+[\d.]+:", line)
                cur_tid = m.group(1) if m else None
                st = []
            else:
                st.append(line.strip())
    flush(cur_tid, st)

    tot = sum(role_tot.values())
    print(f"\n--- CPU Samples ({tot} total) ---")
    print("  By role:", ", ".join(f"{r}={n} ({100*n/tot:.1f}%)" for r, n in role_tot.most_common(8)))
    for role in ("nvn-queue-progr", "nvn-record-*", "nvn-prepare-q1", "guest-*"):
        rt = role_tot[role]
        if not rt:
            continue
        print(f"\n  [{role}] ({rt} samples) Top 8 LEAF:")
        for s, n in role_leaf[role].most_common(8):
            print(f"    {n:4d} ({100*n/rt:5.1f}%)  {s}")
        print(f"  [{role}] Top 8 INCLUSIVE:")
        for s, n in role_incl[role].most_common(8):
            print(f"    {n:4d} ({100*n/rt:5.1f}%)  {s}")

    if decode_unknown and unk_dso_off:
        print("\n--- Decoded [unknown] leaf symbols ---")
        for dso, offs in sorted(unk_dso_off.items(), key=lambda kv: -sum(kv[1].values())):
            syms = load_objdump_syms(dso) if pathlib.Path(dso).exists() else []
            dec: collections.Counter[str] = collections.Counter()
            for off_s, cnt in offs.items():
                sym = sym_lookup(syms, int(off_s, 16)) if syms else None
                dec[sym or f"unresolved+{off_s}"] += cnt
            print(f"  {pathlib.Path(dso).name} ({sum(dec.values())} samples): " +
                  ", ".join(f"{s}={n}" for s, n in dec.most_common(6)))


def summarize(run_dir: pathlib.Path) -> dict:
    tid_names = load_tid_names(run_dir)
    err = parse_game_err(run_dir)
    gpu = load_window_fdinfo(run_dir)
    causal = parse_causal(run_dir, tid_names)
    if gpu and err.get("avg60_fps", 0) > 0:
        gpu["ms_f"] = 1000.0 * gpu["gfx_util"] / err["avg60_fps"]
    return {"dir": str(run_dir), "tid_names": tid_names, "err": err, "gpu": gpu, "causal": causal}


def print_single(s: dict) -> None:
    err, gpu, c = s["err"], s["gpu"], s["causal"]
    print(f"=== {s['dir']} ===")
    if err:
        print(f"Untraced FPS : 60s avg={err['avg60_fps']:.2f}, last-10s={err['last10_fps']:.2f}, buckets={err['buckets']}")
        if err.get("pan"):
            pan = err["pan"]
            print(f"360° Pan FPS : {pan['fps']:.2f} FPS ({pan['frames']} frames in {pan['seconds']:.2f}s)")
        stage_c = err.get("gpl_stage_compiles")
        live_pso = err.get("live_graphics_pso", 0)
        art_c = err.get("artifact_compiles", 0)
        drv_c = err.get("compiler_driver", 0)
        zero_live = (stage_c in (0, None)) and live_pso == 0 and art_c == 0 and drv_c == 0
        status = "OK (zero live compiles)" if zero_live else "WARNING: LIVE COMPILES DETECTED"
        print(
            f"Live Compiles: {status} | stage_compiles={stage_c} live_pso={live_pso} "
            f"artifact={art_c} ({err.get('artifact_compile_ms', 0.0):.0f}ms) driver={drv_c} | "
            f"cache_links={err.get('gpl_cache_only_links')} fast_links={err.get('gpl_fast_links')} "
            f"disk_hits={err.get('gpl_stage_disk_hits')}"
        )
        print(f"DMA-BUF BOs  : {err['live_dmabuf_bos'] or '?'} (cap_hit={err['host_import_cap_hit']}) | event_wait={err['event_waits']}")
        if err["gpl_stats"]:
            print(f"GPL stats    : {err['gpl_stats']}")
        if err.get("latest_window"):
            print(f"Latest Screen: {err['latest_window']}")
    if gpu:
        ms_f = gpu.get("ms_f", 0.0)
        print(f"GPU fdinfo   : {gpu['from']}->{gpu['to']} ({gpu['elapsed_s']:.1f}s) util={100*gpu['gfx_util']:.1f}% (~{ms_f:.2f} ms/f) | vram={gpu['vram']} | gtt={gpu['gtt']} (shared={gpu['shared_gtt']})")
    if c:
        print(f"Traced FPS   : {c['traced_fps']:.3f} FPS ({c['traced_ms_f']:.2f} ms/f over {c['frames']} frames)")
        print(f"Submits/Evts : submits={c['submits_f']:.1f}/f | event_points collapsed={c['ep_collapsed']} split={c['ep_split']} | copies={c['copies']} copied={c['copied_mb_f']:.3f}MB/f fw={c['first_write_mb_f']:.2f}MB/f")
        if c["reg_delta"]:
            print(f"Recorders    : registry_calls={c['reg_delta'][0]:.1f}/f, registry_waits={c['reg_delta'][1]:.1f}/f")
        if c.get("prep_ms"):
            print("Parallel prep (aggregate across workers, ms/f):")
            for k in ("nvn_parallel_preparation_job", "nvn_input_plan_projection"):
                if k in c["prep_ms"]:
                    print(f"  {k:28s}: {c['prep_ms'][k]:6.2f} ms/f  (cnt={c['prep_cnt_f'][k]:5.1f}/f)")
        print("nvn-queue-progr (ms/f):")
        for k in (
            "nvn_queue_owner",
            "nvn_issue(submit)",
            "nvn_issue_aliases",
            "nvn_predicate_admission",
            "nvn_host_park(word=false)",
            "nvn_host_park(word=true)",
            "nvn_gpu_park",
        ):
            if k in c["queue_ms"]:
                print(f"  {k:28s}: {c['queue_ms'][k]:6.2f} ms/f  (cnt={c['queue_cnt_f'][k]:5.1f}/f)")
        if c["sdk_top"]:
            print("Top nvn_sdk stalls (ms/f):")
            for k, ms, cnt in c["sdk_top"][:6]:
                print(f"  {k:38s}: {ms:6.2f} ms/f  (cnt={cnt:4.1f}/f)")
        gb = c.get("gpu_batches")
        if gb:
            print(
                f"GPU Batches  : busy={gb['busy_ms_f']:.2f} ms/f | bubbles={gb['bubble_ms_f']:.2f} ms/f | batches={gb['count_f']:.1f}/f"
            )
            if gb["top"]:
                top_s = ", ".join(f"b{b}={ms:.2f}ms({cbs}cb)" for b, ms, cbs in gb["top"][:5])
                print(f"  top batches: {top_s}")
        rw = c.get("recorded_work")
        if rw:
            print(
                f"Recorded/f   : rp={rw.get('rp', 0):.1f} (cont={rw.get('rp_cont', 0):.1f}) cuts={rw.get('cuts', 0):.1f} "
                f"[tgt={rw.get('cut_target', 0):.1f} img={rw.get('cut_img', 0):.1f} buf={rw.get('cut_buf', 0):.1f} "
                f"qry={rw.get('cut_query', 0):.1f} cmd={rw.get('cut_cmd', 0):.1f} fin={rw.get('cut_fin', 0):.1f}]"
            )
            print(
                f"  queries/f  : occ={rw.get('queries', 0):.1f} flushes={rw.get('q_flushes', 0):.1f} "
                f"wait_copies={rw.get('wait_copies', 0):.1f} vals={rw.get('q_vals', 0):.1f} "
                f"disp={rw.get('r_disp', 0):.1f} reports={rw.get('q_reports', 0):.1f} ts={rw.get('q_ts', 0):.1f} resets={rw.get('q_resets', 0):.1f}"
            )
            print(
                f"  barriers/f : entry={rw.get('entry_bar', 0):.1f} buf={rw.get('buf_bar', 0):.1f} "
                f"dep={rw.get('dep_bar', 0):.1f} img_rel={rw.get('img_rel', 0):.1f} | "
                f"tapes reused={rw.get('native_reused', 0):.1f} cold={rw.get('native_cold', 0):.1f}"
            )


def print_compare(a: dict, b: dict) -> None:
    print(f"=== COMPARE ===\n  Baseline : {a['dir']}\n  Candidate: {b['dir']}\n")

    def row(label: str, va: float, vb: float, unit: str, higher_better: bool = False):
        diff = vb - va
        pct = (100.0 * diff / va) if va else 0.0
        sign = "+" if diff >= 0 else ""
        print(f"  {label:30s}: {va:8.2f} -> {vb:8.2f} {unit:5s} ({sign}{diff:6.2f}, {sign}{pct:5.1f}%)")

    row("Untraced 60s avg FPS", a["err"].get("avg60_fps", 0), b["err"].get("avg60_fps", 0), "FPS", True)
    row("Untraced last-10s FPS", a["err"].get("last10_fps", 0), b["err"].get("last10_fps", 0), "FPS", True)
    row("Traced FPS", a["causal"].get("traced_fps", 0), b["causal"].get("traced_fps", 0), "FPS", True)
    row("Traced frame time", a["causal"].get("traced_ms_f", 0), b["causal"].get("traced_ms_f", 0), "ms/f")
    row("GPU drm-engine-gfx", a["gpu"].get("ms_f", 0), b["gpu"].get("ms_f", 0), "ms/f")
    gba, gbb = a["causal"].get("gpu_batches") or {}, b["causal"].get("gpu_batches") or {}
    if gba or gbb:
        row("GPU batch busy", gba.get("busy_ms_f", 0), gbb.get("busy_ms_f", 0), "ms/f")
        row("GPU inter-batch bubbles", gba.get("bubble_ms_f", 0), gbb.get("bubble_ms_f", 0), "ms/f")
    rwa, rwb = a["causal"].get("recorded_work") or {}, b["causal"].get("recorded_work") or {}
    if rwa or rwb:
        for label, key in (
            ("Rendering cuts", "cuts"),
            ("Occlusion queries", "queries"),
            ("Query WAIT copies", "wait_copies"),
            ("Entry+buf+dep barriers", None),
        ):
            if key is None:
                va = rwa.get("entry_bar", 0) + rwa.get("buf_bar", 0) + rwa.get("dep_bar", 0)
                vb = rwb.get("entry_bar", 0) + rwb.get("buf_bar", 0) + rwb.get("dep_bar", 0)
            else:
                va, vb = rwa.get(key, 0), rwb.get(key, 0)
            row(label, va, vb, "/f")
    for k in (
        "nvn_queue_owner",
        "nvn_issue(submit)",
        "nvn_issue_aliases",
        "nvn_predicate_admission",
        "nvn_host_park(word=false)",
        "nvn_host_park(word=true)",
        "nvn_gpu_park",
    ):
        va = a["causal"].get("queue_ms", {}).get(k, 0.0)
        vb = b["causal"].get("queue_ms", {}).get(k, 0.0)
        if va or vb:
            row(k, va, vb, "ms/f")


def main() -> int:
    ap = argparse.ArgumentParser(description="Analyze or compare Zelda performance runs")
    ap.add_argument("paths", nargs="+", help="One run dir, or two with --compare")
    ap.add_argument("--compare", action="store_true", help="Compare baseline and candidate runs")
    ap.add_argument("--cpu", action="store_true", help="Include per-role samples.txt leaf/inclusive breakdown")
    ap.add_argument("--decode-unknown", action="store_true", help="Decode stripped [unknown] leaves via objdump -t")
    args = ap.parse_args()

    if args.compare:
        if len(args.paths) != 2:
            ap.error("--compare requires exactly 2 run directories")
        a = summarize(pathlib.Path(args.paths[0]))
        b = summarize(pathlib.Path(args.paths[1]))
        print_compare(a, b)
        if args.cpu or args.decode_unknown:
            analyze_cpu(pathlib.Path(args.paths[1]), b["tid_names"], args.decode_unknown)
    else:
        for p in args.paths:
            path = pathlib.Path(p)
            s = summarize(path)
            print_single(s)
            if args.cpu or args.decode_unknown:
                analyze_cpu(path, s["tid_names"], args.decode_unknown)
    return 0


if __name__ == "__main__":
    sys.exit(main())
