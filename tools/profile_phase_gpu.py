"""Summarize physically joined native programs; never export device addresses or shader identities."""
from collections import Counter, defaultdict
import re
from statistics import median

from diagnostics.frame_causal import number, word
from profile_phase_summary import write_json


KEY = re.compile(r"[0-9a-f]{64}")


def shape(row):
    text = word(row, "ops") or ""
    if re.fullmatch(r"[a-z_]+:[0-9]+(?:,[a-z_]+:[0-9]+)*", text):
        return {op: int(count) for op, count in (item.split(":") for item in text.split(","))}
    return {}


def details(program, ops):
    expected = shape(program)
    bits = number(program, "valid_bits", 0)
    if not 1 <= bits <= 64 or len(ops) != sum(expected.values()):
        return None
    groups, totals = Counter(), Counter()
    left, right = number(program, "ticks_begin"), number(program, "ticks_end")
    mask = (1 << bits) - 1
    if None in (left, right):
        return None
    duration = (right - left) & mask
    previous = 0
    for i, op in enumerate(sorted(ops, key=lambda row: number(row, "op", -1))):
        if number(op, "op") != i or number(op, "valid_bits") != bits or number(op, "op_ns") is None:
            return None
        ticks = [number(op, field) for field in ("ticks_begin", "ticks_ready", "ticks_end")]
        if None in ticks:
            return None
        begin, ready, end = ((tick - left) & mask for tick in ticks)
        if not previous <= begin <= ready <= end <= duration:
            return None
        kind = word(op, "kind")
        groups[kind] += 1
        totals[kind] += number(op, "op_ns")
        previous = end
    return totals if groups == expected else None


def collect(run, phases, joined, compiler):
    # The phase collector already checked admission, retirement, queue clock
    # calibration, submit interval and both GPU endpoints for these exact slots.
    phase_name = {p["generation"]: name for name, p in phases.items()}
    groups, detailed, storage = defaultdict(lambda: defaultdict(list)), defaultdict(list), {}
    installs = defaultdict(set)
    for (gen, _, _, _), program in joined.items():
        signature = tuple(sorted(shape(program).items()))
        ns = number(program, "ns")
        if signature and ns is not None:
            groups[phase_name[gen]][signature].append(ns)
    log = run / "game.err"
    if log.exists():
        with log.open(errors="replace") as lines:
            for row in lines:
                if row.startswith("native.startup compute installed "):
                    source, key, fp = (word(row, field) or "" for field in ("source", "key", "artifact"))
                    if all(KEY.fullmatch(s) for s in (source, key, fp)):
                        installs[fp].add((source, key))
                elif row.startswith("nvn.gpu_op ") and " op=" in row:
                    key = tuple(number(row, k) for k in ("phase", "owner", "batch", "slot"))
                    if key in joined:
                        detailed[key].append(row)
                elif row.startswith(("nvn.timestamp_storage ", "nvn.probe_storage ")):
                    detail = {key: n for key in (
                        "sealed_leases", "native_pages_created", "created", "reused", "cache_full_drops",
                        "pressure_skips", "peak_pending", "peak_pending_marks", "idle", "idle_marks"
                    ) if (n := number(row, key)) is not None}
                    storage[row.split()[0]] = detail
    breakdown = defaultdict(lambda: defaultdict(list))
    omitted = Counter()
    dispatch_samples, unavailable = defaultdict(list), Counter()
    for key, ops in detailed.items():
        program = joined[key]
        name = phase_name[key[0]]
        totals = details(program, ops)
        if totals is None:
            omitted[name] += 1
            continue
        signature = tuple(sorted(shape(program).items()))
        breakdown[name][signature].append((number(program, "ns"), totals))
        for op in ops:
            if word(op, "kind") != "dispatch":
                continue
            fp = word(op, "artifact")
            installed = installs.get(fp, set())
            dims = word(op, "groups") or ""
            if not compiler or len(installed) != 1 or not re.fullmatch(r"[0-9]+x[0-9]+x[0-9]+", dims):
                unavailable[name] += 1
                continue
            (source, artifact), = installed
            dispatch_samples[name, source, artifact, fp, dims, number(op, "op")].append(number(op, "op_ns"))
    dispatches = [
        dict(phase=name, source=source, artifact_key=artifact, fingerprint=fp, groups=dims,
             op_index=index, samples=len(ns), median_op_ns=median(ns), sum_op_ns=sum(ns))
        for (name, source, artifact, fp, dims, index), ns in sorted(dispatch_samples.items())]
    write_json(run / "shader-dispatches-private.json", dict(
        schema_version=1, run=run.name, compiler_id=compiler, dispatches=dispatches,
        unidentified_dispatch_samples=unavailable, incomplete_programs=omitted,
        scope="Complete sampled programs inside calibrated phase windows; dispatch envelopes, not shader-only cycles."))
    result = {}
    for name in phases:
        top = sorted(groups[name].items(), key=lambda kv: -sum(kv[1]))[:5]
        result[name] = dict(
            top_by_total_sampled_envelope=[
                dict(ops=dict(sig), programs=len(values), median_ms=median(values) / 1e6,
                     sum_ms=sum(values) / 1e6) for sig, values in top],
            complete_detailed_programs=[
                dict(ops=dict(sig), programs=len(values),
                     median_outer_ms=median(val for val, _ in values) / 1e6,
                     median_sum_op_ms={op: median(t[op] for _, t in values) / 1e6 for op, _ in sig})
                for sig, values in breakdown[name].items()],
            incomplete_or_invalid_details=omitted[name])
    return dict(phases=result, last_reported_run_storage=storage,
                boundary="Captured GPU envelopes include dependencies, not whole-phase utilization. "
                         "Detailed operation medians are over complete matching marked programs only.")
