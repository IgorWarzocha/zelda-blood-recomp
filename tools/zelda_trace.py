"""Normalise one run's frame-causal.tsv and perf IPs into tables, frames and SQL."""
from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
import re
import sqlite3
import statistics

KV = re.compile(r"(\w+)=(\S+)")
SCHEMA = "frame-causal-v3"
# Kinds the frame analysis depends on. A capture without them is schema drift, not zero work.
REQUIRED = ("guest_present_complete", "nvn_direct_batch")


def kv(text):
    """First occurrence wins: emitters append caller fields after the owned ones."""
    out = {}
    for key, value in KV.findall(text):
        out.setdefault(key, value)
    return out


def role(name):
    for prefix in ("guest-", "nvn-prep-", "nvn-record"):
        if name.startswith(prefix):
            return prefix + "*"
    return name


@dataclass
class Trace:
    path: Path
    header: str = ""
    version: str = ""
    presents: list = field(default_factory=list)          # completed_ns per guest frame
    events: list = field(default_factory=list)            # (ts, tid, kind, detail)
    spans: list = field(default_factory=list)             # (tid, kind, begin, end, detail)
    intervals: list = field(default_factory=list)         # (tid, kind, begin, end, name, detail)
    gpu: list = field(default_factory=list)               # (owner, label, generation, begin_ns, end_ns)
    batches: list = field(default_factory=list)           # (ts, tid, batch, opened_ns, draws, dispatches, rps)
    threads: dict = field(default_factory=dict)           # tid -> name
    kinds: set = field(default_factory=set)
    footer: str = ""

    def problems(self):
        out = []
        if self.version != SCHEMA:
            out.append(f"trace schema {self.version or 'unknown'} (expected {SCHEMA}); GPU batch timing unavailable")
        missing = [k for k in REQUIRED if k not in self.kinds]
        if missing:
            out.append("trace lacks required kinds " + ", ".join(missing) + " (schema drift: fix the emitter or tools/zelda_trace.py)")
        if "dropped=0" not in self.footer and self.footer:
            out.append("trace dropped records: " + self.footer)
        return out


def load(run: Path) -> Trace | None:
    path = run / "frame-causal.tsv"
    if not path.is_file():
        return None
    trace = Trace(path)
    open_spans = {}
    clocks = {}
    pending_gpu = []
    with path.open(errors="replace") as stream:
        for line in stream:
            if line.startswith("#"):
                if not trace.header:
                    trace.header = line[1:].strip()
                    trace.version = trace.header.split()[0]
                elif line.startswith("# capture_end"):
                    trace.footer = line[2:].strip()
                continue
            parts = line.rstrip("\n").split("\t", 3)
            if len(parts) < 3:
                continue
            ts, tid, kind = int(parts[0]), int(parts[1]), parts[2]
            detail = parts[3] if len(parts) > 3 else ""
            trace.kinds.add(kind)
            if kind == "thread_name":
                trace.threads[tid] = detail.removeprefix("name=")
                continue
            if kind in ("capture_start", "guest_present_complete"):
                match = re.search(r"completed_ns=(\d+)", detail)
                trace.presents.append(int(match[1]) if match else ts)
            elif kind == "span_begin":
                fields = kv(detail)
                open_spans[(tid, fields.get("id"))] = (ts, fields.get("kind", "?"), detail)
                trace.kinds.add(fields.get("kind", "?"))
                continue
            elif kind == "span_end":
                fields = kv(detail)
                begun = open_spans.pop((tid, fields.get("id")), None)
                if begun:
                    trace.spans.append((tid, begun[1], begun[0], ts, begun[2]))
                continue
            elif kind == "host_interval":
                fields = kv(detail)
                trace.intervals.append((tid, fields.get("kind", "?"), int(fields.get("begin_ns", ts)),
                                        int(fields.get("end_ns", ts)), fields.get("name", ""), detail))
                trace.kinds.add(fields.get("kind", "?"))
                continue
            elif kind == "gpu_clock":
                fields = kv(detail)
                clocks.setdefault(fields["owner"], (int(fields["device_tick"]), int(fields["host_ns"])))
            elif kind == "gpu_result":
                pending_gpu.append(kv(detail))
            elif kind == "nvn_direct_batch":
                fields = kv(detail)
                trace.batches.append((ts, tid, int(fields.get("batch", 0)), int(fields.get("opened_ns", 0)),
                                      int(fields.get("draws", 0)), int(fields.get("dispatches", 0)),
                                      int(fields.get("rps_opened", 0))))
            trace.events.append((ts, tid, kind, detail))
    any_clock = next(iter(clocks.values()), None)
    for fields in pending_gpu:
        clock = clocks.get(fields.get("owner")) or any_clock
        if clock is None or not fields.get("result", "").startswith("Ok") or "ticks_begin" not in fields:
            continue
        period = float(fields.get("period_ns", 1.0))
        begin = clock[1] + (int(fields["ticks_begin"]) - clock[0]) * period
        end = clock[1] + (int(fields["ticks_end"]) - clock[0]) * period
        trace.gpu.append((fields.get("owner"), fields.get("label", "?"), int(fields.get("generation", 0)),
                          int(begin), int(end)))
    return trace


def union_ns(intervals, lo, hi):
    """Covered nanoseconds of [lo, hi) by possibly overlapping intervals."""
    clipped = sorted((max(b, lo), min(e, hi)) for b, e in intervals if e > lo and b < hi)
    total, cursor = 0, lo
    for begin, end in clipped:
        begin = max(begin, cursor)
        if end > begin:
            total += end - begin
            cursor = end
    return total


def frames(trace: Trace):
    """Per guest frame: wall, nvn GPU busy envelope, batches and the waits inside it."""
    gpu_batches = [(b, e) for _, label, _, b, e in trace.gpu if label == "nvn_batch"]
    present_gpu = [(b, e) for _, label, _, b, e in trace.gpu if label != "nvn_batch"]
    rows = []
    where = lambda tid: role(trace.threads.get(tid, f"tid:{tid}")) if trace.threads else None  # noqa: E731
    for index in range(1, len(trace.presents)):
        lo, hi = trace.presents[index - 1], trace.presents[index]
        inside = [b for b in trace.batches if lo < b[0] <= hi]
        waits = {}
        for tid, kind, begin, end, _ in trace.spans:
            if end > lo and begin < hi and kind not in ("wsi_acquire", "wsi_present", "native_enqueue"):
                key = f"{kind}@{where(tid)}" if where(tid) else kind
                waits[key] = waits.get(key, 0) + min(end, hi) - max(begin, lo)
        for tid, kind, begin, end, name, _ in trace.intervals:
            if end > lo and begin < hi:
                key = f"{kind}:{name}" if name else kind
                key = f"{key}@{where(tid)}" if where(tid) else key
                waits[key] = waits.get(key, 0) + min(end, hi) - max(begin, lo)
        rows.append(dict(
            index=index, begin_ns=lo, end_ns=hi, ms=(hi - lo) / 1e6,
            gpu_busy_ms=union_ns(gpu_batches, lo, hi) / 1e6 if gpu_batches else None,
            present_gpu_ms=union_ns(present_gpu, lo, hi) / 1e6 if present_gpu else None,
            batches=len(inside), draws=sum(b[4] for b in inside), dispatches=sum(b[5] for b in inside),
            waits={k: v / 1e6 for k, v in sorted(waits.items(), key=lambda kv: -kv[1])},
        ))
    return rows


def idle_worker_wait(key):
    """Parked guest worker threads are mostly idle; summed they dwarf the frame. Kept in `sql`."""
    return key.startswith(("host_park", "guest_gate")) and key.endswith("@guest-*")


def frame_summary(rows):
    if not rows:
        return {}
    ms = sorted(r["ms"] for r in rows)
    draws = [r["draws"] for r in rows]
    busy = [r["gpu_busy_ms"] for r in rows if r["gpu_busy_ms"] is not None]
    waits = {}
    for row in rows:
        for key, value in row["waits"].items():
            if not idle_worker_wait(key):
                waits[key] = waits.get(key, 0.0) + value / len(rows)
    out = dict(frames=len(rows), mean_ms=statistics.fmean(ms), p50_ms=ms[len(ms) // 2],
               p90_ms=ms[min(len(ms) - 1, int(len(ms) * 0.9))], max_ms=ms[-1],
               fps=1000.0 * len(rows) / sum(ms),
               batches_f=statistics.fmean(r["batches"] for r in rows),
               draws_f=statistics.fmean(draws), min_draws=min(draws), max_draws=max(draws),
               waits_ms_f=dict(sorted(waits.items(), key=lambda kv: -kv[1])[:6]))
    if busy:
        out["gpu_busy_ms_f"] = statistics.fmean(busy)
        out["gpu_idle_ms_f"] = out["mean_ms"] - out["gpu_busy_ms_f"]
    return out


def ips(run: Path):
    """(ts_ns, tid, symbol, dso) for every CPU sample; direct IPs need no unwinding."""
    path = run / "cpu-profile-private/ips.txt"
    if not path.is_file():
        return []
    rows = []
    pattern = re.compile(r"^\s*(\d+)\s+(\d+)\.(\d+):\s+[0-9a-f]+\s+(.*?)\s+\(([^)]*)\)\s*$")
    with path.open(errors="replace") as stream:
        for line in stream:
            match = pattern.match(line)
            if match:
                ts = int(match[2]) * 1_000_000_000 + int(match[3].ljust(9, "0")[:9])
                rows.append((ts, int(match[1]), match[4], match[5].rsplit("/", 1)[-1]))
    return rows


def cpu_slices(run: Path):
    """Only complete on-CPU intervals. The capture may start or end mid-slice."""
    previous = {}
    paired = False
    with (run / "cpu-profile-private/switches.txt").open() as stream:
        for line in stream:
            if "PERF_RECORD_LOST" in line:
                raise ValueError("lost perf records in switches.txt")
            if "PERF_RECORD_SWITCH" not in line:
                continue
            tid, stamp, kind, action, *flags = line.split()
            if kind != "PERF_RECORD_SWITCH" or action not in ("IN", "OUT"):
                raise ValueError(f"unexpected switch record: {line.strip()}")
            tid = int(tid)
            seconds, fraction = stamp.removesuffix(":").split(".")
            ts = int(seconds) * 1_000_000_000 + int(fraction.ljust(9, "0")[:9])
            if tid in previous:
                last, edge = previous[tid]
                if last > ts or edge == action:
                    raise ValueError(f"discontinuous switch records for tid {tid} at {stamp}")
                if action == "OUT":
                    paired = True
                    yield tid, last, ts, "preempt" in flags
            previous[tid] = ts, action
    if not paired:
        raise ValueError("no complete thread switches recorded")


TABLES = """
threads(tid, name)
frames(idx, begin_ns, end_ns, ms, gpu_busy_ms, batches, draws)
events(ts, tid, kind, detail)          -- every point event; detail is k=v text
spans(tid, kind, begin_ns, end_ns, detail)
intervals(tid, kind, begin_ns, end_ns, name, detail)   -- host stalls >= 100 us (nvn_sdk, host_park, guest_gate)
gpu(owner, label, generation, begin_ns, end_ns)  -- label nvn_batch = direct NVN batch envelope
batches(ts, tid, batch, opened_ns, draws, dispatches, rps)
submits(batch, begin_ns, end_ns)        -- accepted direct queue calls including the renderer lock
field(detail, 'key')                   -- SQL function: first k=v token, NULL if missing
samples(ts, tid, sym, dso)              -- perf direct-IP samples (cpu-clock:u)
cpu_slices(tid, begin_ns, end_ns, preempted)   -- complete IN/OUT pairs, requires --switch-events
""".strip()


def database(run: Path, trace: Trace | None, names: dict):
    db = sqlite3.connect(":memory:")
    db.create_function("field", 2, lambda detail, key: kv(detail or "").get(key), deterministic=True)
    db.executescript("""
        create table threads(tid integer primary key, name text);
        create table frames(idx integer, begin_ns integer, end_ns integer, ms real, gpu_busy_ms real, batches integer, draws integer);
        create table events(ts integer, tid integer, kind text, detail text);
        create table spans(tid integer, kind text, begin_ns integer, end_ns integer, detail text);
        create table intervals(tid integer, kind text, begin_ns integer, end_ns integer, name text, detail text);
        create table gpu(owner text, label text, generation integer, begin_ns integer, end_ns integer);
        create table batches(ts integer, tid integer, batch integer, opened_ns integer, draws integer, dispatches integer, rps integer);
        create table submits(batch integer, begin_ns integer, end_ns integer);
        create table samples(ts integer, tid integer, sym text, dso text);
    """)
    db.executemany("insert into threads values (?, ?)", names.items())
    if trace is not None:
        db.executemany("insert into frames values (?, ?, ?, ?, ?, ?, ?)",
                       [(r["index"], r["begin_ns"], r["end_ns"], r["ms"], r["gpu_busy_ms"], r["batches"], r["draws"])
                        for r in frames(trace)])
        db.executemany("insert into events values (?, ?, ?, ?)", trace.events)
        db.executemany("insert into spans values (?, ?, ?, ?, ?)", trace.spans)
        db.executemany("insert into intervals values (?, ?, ?, ?, ?, ?)", trace.intervals)
        db.executemany("insert into gpu values (?, ?, ?, ?, ?)", trace.gpu)
        db.executemany("insert into batches values (?, ?, ?, ?, ?, ?, ?)", trace.batches)
        db.executemany("insert into submits values (?, ?, ?)", (
            (row["batch"], row["begin_ns"], row["end_ns"])
            for _, _, kind, detail in trace.events if kind == "nvn_direct_submit"
            for row in (kv(detail),) if row.get("accepted") == "true"
        ))
    db.executemany("insert into samples values (?, ?, ?, ?)", ips(run))
    return db


def add_cpu_slices(db, run: Path):
    db.execute("create table cpu_slices(tid integer, begin_ns integer, end_ns integer, preempted integer)")
    db.executemany("insert into cpu_slices values (?, ?, ?, ?)", cpu_slices(run))
    db.execute("create index slices_by_thread on cpu_slices(tid, begin_ns)")
