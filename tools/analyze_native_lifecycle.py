#!/usr/bin/env python3
"""Summarize private real-game lifecycle receipts by wall-clock phase windows.

Phase bounds are Unix seconds, inclusive start and exclusive end. Output contains
only aggregate counts and opaque digests; source logs remain private.
"""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re

TIME = re.compile(r"^t_us=(\d+) ")
ARRAY = r"\[([0-9a-f, ]+)\]"
GRAPHICS = re.compile(r"\((Vertex|Fragment|Geometry|TessControl|TessEval|Task|Mesh), " + ARRAY + r", " + ARRAY + r"\)")
PROGRAM = re.compile(r"\((Vertex|Fragment|Geometry|TessControl|TessEval|Task|Mesh|Compute), " + ARRAY + r"\)")


def bytes_id(value, base):
    parts = value.split(", ")
    if len(parts) != 32:
        raise ValueError("invalid shader identity length")
    return bytes(int(part, base) for part in parts).hex()


def digest(value):
    return hashlib.sha256(value.encode()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    parser.add_argument("--phase", action="append", required=True, metavar="NAME:UNIX_START:UNIX_END")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    phases = {}
    for spec in args.phase:
        name, first, last = spec.split(":")
        first, last = float(first), float(last)
        if name in phases or first >= last:
            raise ValueError("duplicate phase or invalid phase bounds")
        phases[name] = {"bounds": (first, last), "sources": set(), "pso": set(),
                        "ids": set(), "source_buckets": Counter(), "pso_buckets": Counter()}
    owner_keys, finalized, programs, snapshots = {}, [], {}, []
    anomalies = Counter()
    with args.trace.open() as stream:
        header = stream.readline()
        match = re.search(r"wall_start_us=(\d+)", header)
        if not header.startswith("nvn-lifecycle-v1 ") or not match:
            raise ValueError("invalid lifecycle header")
        anchor = int(match.group(1))
        for line in stream:
            if not line.endswith("\n"):
                anomalies["partial_final_line"] += 1
                break
            match = TIME.match(line)
            if not match:
                anomalies["invalid_line"] += 1
                continue
            when = (anchor + int(match.group(1))) / 1_000_000
            if " pso=owner_insert " in line:
                match = re.search(r" id=(\d+) key=(.*)$", line)
                if match:
                    ident, key = int(match.group(1)), match.group(2)
                    if ident in owner_keys and owner_keys[ident] != key:
                        anomalies["owner_id_multiple_keys"] += 1
                    owner_keys[ident] = key
            elif " program=set " in line:
                match = re.search(r" serial=(\d+) stages=(.*)$", line)
                if match:
                    programs[int(match.group(1))] = {bytes_id(v, 10) for _, v in PROGRAM.findall(match.group(2))}
            elif " program=finalize " in line:
                match = re.search(r" serial=Some\((\d+)\)", line)
                if match:
                    finalized.append((when, int(match.group(1))))
            elif " catalog=executor_pso " in line:
                match = re.search(r" retained_ids=\[([^]]*)\]", line)
                if match:
                    snapshots.append((when, {int(v) for v in match.group(1).split(", ") if v}))
            elif " use=" in line:
                match = re.search(r" use=(graphics|compute) pso=(\d+) ", line)
                if not match:
                    anomalies["bad_use"] += 1
                    continue
                kind, ident = match.group(1), int(match.group(2))
                separator = " stages=" if kind == "graphics" else " source="
                captured = line.split(" key=", 1)[-1].split(separator, 1)[0]
                key = captured[5:-1] if captured.startswith("Some(") and captured.endswith(")") else None
                if key is None:
                    anomalies["use_without_unique_key"] += 1
                if ident not in owner_keys:
                    anomalies["use_without_owner_insert"] += 1
                if kind == "graphics":
                    tail = line.rsplit(" stages=", 1)[-1]
                    sources = {bytes_id(source, 10) for _, source, _ in GRAPHICS.findall(tail)}
                else:
                    found = re.search(r" source=" + ARRAY, line)
                    sources = {bytes_id(found.group(1), 16)} if found else set()
                if not sources:
                    anomalies["use_without_source"] += 1
                for phase in phases.values():
                    if phase["bounds"][0] <= when < phase["bounds"][1]:
                        phase["sources"].update(sources)
                        phase["source_buckets"].update(sources)
                        phase["ids"].add(ident)
                        if key is not None:
                            identity = digest(key)
                            phase["pso"].add(identity)
                            phase["pso_buckets"][identity] += 1
    output = {"format": 1, "trace_anchor_unix_us": anchor, "anomalies": dict(anomalies),
              "semantics": "one use receipt per run-local PSO per second; recorded, not GPU completion; catalog membership is not physical lifetime; opaque PSO digest hashes same-build Debug key",
              "phases": {}, "intersections": {}}
    for name, phase in phases.items():
        end = phase["bounds"][1]
        candidates = [(t, s) for t, s in snapshots if t < end]
        snapshot_time, catalog = candidates[-1] if candidates else (None, set())
        finalized_ids = {serial for t, serial in finalized if t < end}
        finalized_sources = set().union(*(programs.get(serial, set()) for serial in finalized_ids))
        output["phases"][name] = {"unix_bounds": phase["bounds"], "sources": len(phase["sources"]),
            "exact_pso_keys": len(phase["pso"]), "run_local_pso_ids": len(phase["ids"]),
            "used_pso_retained_at_latest_snapshot": len(phase["ids"] & catalog),
            "latest_catalog_snapshot_unix": snapshot_time,
            "program_finalizations_observed_by_end": len(finalized_ids),
            "used_sources_in_finalized_programs": len(phase["sources"] & finalized_sources),
            "top_sources_by_pso_use_buckets": [(digest(source), count) for source, count in phase["source_buckets"].most_common(8)],
            "top_pso_key_digests_by_observed_seconds": phase["pso_buckets"].most_common(8)}
    names = list(phases)
    for i, left in enumerate(names):
        for right in names[i + 1:]:
            a, b = phases[left], phases[right]
            common = a["sources"] & b["sources"]
            candidates = [s for t, s in snapshots if t < b["bounds"][1]]
            later_catalog = candidates[-1] if candidates else set()
            output["intersections"][left + ":" + right] = {
                "sources": len(common), "left_only_sources": len(a["sources"] - b["sources"]),
                "right_only_sources": len(b["sources"] - a["sources"]),
                "exact_pso_keys": len(a["pso"] & b["pso"]),
                "left_only_pso_keys": len(a["pso"] - b["pso"]),
                "right_only_pso_keys": len(b["pso"] - a["pso"]),
                "earlier_pso_ids_retained_at_later_snapshot": len(a["ids"] & later_catalog),
                "sample_shared_source_digests": sorted(digest(source) for source in common)[:8],
                "sample_left_only_source_digests": sorted(digest(source) for source in a["sources"] - b["sources"])[:8],
                "sample_right_only_source_digests": sorted(digest(source) for source in b["sources"] - a["sources"])[:8],
                "sample_shared_pso_key_digests": sorted(a["pso"] & b["pso"])[:8]}
    if len(names) > 1:
        common_sources = set.intersection(*(phases[name]["sources"] for name in names))
        common_pso = set.intersection(*(phases[name]["pso"] for name in names))
        output["all_phases"] = {"sources": len(common_sources), "exact_pso_keys": len(common_pso),
            "sample_source_digests": sorted(digest(source) for source in common_sources)[:8],
            "sample_pso_key_digests": sorted(common_pso)[:8]}
    args.output.write_text(json.dumps(output, indent=2) + "\n")


if __name__ == "__main__":
    main()
