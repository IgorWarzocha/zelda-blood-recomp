"""Join observed live cache probes to GUI preparation by native executable key, not recipe."""
from collections import Counter, defaultdict

from diagnostics.frame_causal import number, word


def collect(run, events):
    startup = defaultdict(set)
    dispositions = Counter()
    snapshot = None
    err = run / "game.err"
    if err.is_file():
        with err.open(errors="replace") as lines:
            for line in lines:
                if line.startswith("nvn.graphics_startup_pso "):
                    key, outcome = word(line, "key"), word(line, "outcome")
                    if key and outcome:
                        route = word(line, "heap") or "unrecorded"
                        startup[route, key].add(outcome)
                        dispositions[route, outcome] += 1
                elif line.startswith("nvn.graphics_heap "):
                    fields = {k: number(line, k) for k in ("snapshots", "reused", "written_rows",
                              "capacity_rows", "addressed_rows", "snapshot_bytes")}
                    if all(v is not None for v in fields.values()) and (
                            snapshot is None or fields["snapshots"] > snapshot["snapshots"]):
                        snapshot = fields

    requests = {}
    probes = defaultdict(set)
    rows = Counter()
    unmatched = replaced = resident = 0
    for _, _, kind, row in events:
        if kind != "nvn_graphics_pso":
            continue
        phase, pso = word(row, "phase"), number(row, "pso")
        if phase == "resident_selected":
            resident += 1
        elif phase == "request" and pso is not None:
            key = word(row, "key")
            replaced += int(pso in requests)
            requests[pso] = (word(row, "heap") or "unrecorded", key)
        elif phase == "cache_probe":
            identity = requests.pop(pso, None)
            if identity is None or identity[1] is None:
                unmatched += 1
                continue
            route, key = identity
            outcomes = startup.get(identity, set())
            gui = ("prepared" if outcomes & {"driver_only", "resident"} else
                   "not_prepared" if outcomes else "no_record")
            result = word(row, "result")
            category = ("unavailable" if word(row, "supported") != "true" else
                        {"Ok(true)": "warm", "Ok(false)": "compile_required"}.get(result, "error"))
            group = (route, gui, category)
            probes[group].add(key)
            rows[group] += 1
    return dict(
        scope="GUI preparation log joined to live cache probes in the causal trace; resident selections have no key. "
              "No GUI record is not a failed compile. Heap counters are the highest emitted snapshot, not totals.",
        startup_unique_keys=len(startup),
        startup_records=[dict(heap=route, outcome=outcome, records=n)
                         for (route, outcome), n in sorted(dispositions.items())],
        traced_cache_probes=[dict(heap=route, gui=gui, result=result, requests=n,
                                  unique_keys=len(probes[route, gui, result]))
                             for (route, gui, result), n in sorted(rows.items())],
        traced_resident_selections=resident, unmatched_probes=unmatched,
        unmatched_requests=len(requests) + replaced, heap_snapshot=snapshot)
