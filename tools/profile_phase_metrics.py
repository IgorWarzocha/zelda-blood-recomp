"""Player cadence and host work in the joined monotonic windows, not FPS estimates from submits."""
from collections import Counter, defaultdict
from math import ceil
from statistics import median

from diagnostics.frame_causal import guest_boundary, number, word
import profile_phase_gpu


def distribution(values):
    if not values:
        return None
    ordered = sorted(values)
    return dict(n=len(values), p50=median(ordered), p95=ordered[ceil(.95 * len(ordered)) - 1],
                maximum=ordered[-1])


def cadence(edges):
    edges = sorted(edges)
    intervals = [(b - a) / 1e6 for a, b in zip(edges, edges[1:])]
    continuous = intervals and min(intervals) > 0
    return dict(events=len(edges),
                first_to_last_hz=(len(edges) - 1) * 1e9 / (edges[-1] - edges[0]) if continuous else None,
                observed_interval_ms=distribution(intervals) if continuous else None)


def counter_delta(rows):
    """Snapshot counters cover only complete interior deltas, never a whole phase by extrapolation."""
    if len(rows) < 2:
        return None
    keys = set(rows[0][1]).intersection(*(values for _, values in rows[1:]))
    if any(b[k] < a[k] for (_, a), (_, b) in zip(rows, rows[1:]) for k in keys):
        return dict(snapshots=len(rows), unavailable="counter reset or mixed counter owners")
    return dict(snapshots=len(rows), elapsed_ms=(rows[-1][0] - rows[0][0]) / 1e6,
                delta={k: rows[-1][1][k] - rows[0][1][k] for k in sorted(keys)})


def driver_allocations(allocations):
    sites = defaultdict(list)
    for row in allocations:
        sites[row["site"], row["heap"]].append(row)
    owners = []
    for (site, heap), rows in sites.items():
        wall = [(row["end_ns"] - row["begin_ns"]) / 1e6 for row in rows]
        cpu = [row["cpu_ns"] / 1e6 for row in rows if row["cpu_ns"] is not None and row["cpu_ns"] >= 0]
        owners.append(dict(site=site, heap=heap, memory_types=sorted({row["memory_type"] for row in rows}),
                           tids=sorted({row["tid"] for row in rows}),
                           calls=len(rows), allocated_bytes=sum(row["bytes"] for row in rows if row["success"]),
                           failures=sum(not row["success"] for row in rows),
                           driver_wall_ms_sum=sum(wall), driver_wall_ms=distribution(wall),
                           driver_cpu_calls=len(cpu), driver_cpu_ms_sum=sum(cpu) if cpu else None))
    return sorted(owners, key=lambda owner: (-owner["driver_wall_ms_sum"], owner["site"], owner["heap"]))


def retirement_overlaps(retired, start, end):
    groups = defaultdict(list)
    for begin, stop, tid, kind, route, count in retired:
        if begin < end and start < stop:
            groups[kind, route].append((tid, min(stop, end) - max(begin, start), count))
    return [dict(kind=kind, route=route, cohorts=len(rows), programs=sum(n for _, _, n in rows),
                 tids=sorted({tid for tid, _, _ in rows}),
                 overlapping_wall_ms_sum=sum(ns for _, ns, _ in rows) / 1e6)
            for (kind, route), rows in sorted(groups.items())]


def largest_submit_gaps(submits, allocations, issue_cuts, retired):
    gaps = []
    for owner, rows in sorted(submits.items()):
        rows.sort(key=lambda row: row[1])  # actual API return, not trace arrival
        candidates = [(next_begin - prior_end, prior_end, next_begin, prior_batch, next_batch, tid, next_tid)
                      for (_, prior_end, prior_batch, tid), (next_begin, _, next_batch, next_tid) in zip(rows, rows[1:])
                      if next_begin > prior_end]
        for delta, begin, end, a, b, tid, next_tid in sorted(candidates, reverse=True)[:3]:
            cut = issue_cuts.get((tid, a))
            gaps.append(dict(owner=owner, before_batch=a, after_batch=b, gap_ms=delta / 1e6,
                             before_tid=tid, after_tid=next_tid,
                             prior_issue_cut=cut[1] if cut and begin <= cut[0] <= end else None,
                             overlapping_retirements=retirement_overlaps(retired, begin, end) or None,
                             monotonic_ns=[begin, end],
                             driver_memory=driver_allocations(
                                 [row for row in allocations if begin <= row["begin_ns"] <= row["end_ns"] <= end]
                             ) if allocations else None))
    return gaps


def host_window(events, bounds):
    if bounds is None:
        return None
    start, end = bounds
    displayed, skipped, queue, lock_ns, driver_ns = [], Counter(), Counter(), [], []
    movies, spans, durations = defaultdict(list), {}, defaultdict(list)
    cuts, programs, publication, bytes_by_kind = Counter(), Counter(), Counter(), Counter()
    pso, predicates, stage = Counter(), Counter(), []
    storage, storage_lanes = Counter(), defaultdict(list)
    submits, allocations = defaultdict(list), []
    retired, issue_cuts = [], {}
    readback_arena = []
    ordered = Counter()
    linked_batches = {}
    for ns, tid, kind, detail in events:
        if kind == "guest_present_complete":
            boundary = guest_boundary(kind, detail, ns)
            if boundary and start <= boundary[0] < end:
                if boundary[1] == "true":
                    displayed.append(boundary[0])
                else:
                    skipped[boundary[1] or "unknown"] += 1
        if not start <= ns < end:
            continue
        if kind == "video_delivered":
            movies[word(detail, "decoder")].append(ns)
        elif kind in ("span_begin", "span_end"):
            op = word(detail, "kind")
            if op in ("video_decoder_acquire", "video_plane_copy"):
                key = (tid, op, number(detail, "id"))
                if kind == "span_begin":
                    spans[key] = ns
                elif key in spans:
                    durations[op].append((ns - spans.pop(key)) / 1e6)
        elif kind == "nvn_issue_cut":
            reason = word(detail, "cause")
            issue_cuts[tid, number(detail, "batch")] = (ns, reason)
            cuts[reason] += 1
            programs[reason] += number(detail, "programs")
        elif kind == "nvn_ordered_encoding":
            reuse = word(detail, "reused")
            if reuse in ("true", "false"):
                ordered["material_reuses" if reuse == "true" else "material_misses"] += 1
        elif kind == "nvn_ordered_batch":
            row = {key: number(detail, key) for key in (
                "batch", "logical", "physical", "linked", "reused", "recorded", "fused_members")}
            if None not in row.values():
                row.update((key, value) for key in ("first_use", "repeat_use")
                           if (value := number(detail, key)) is not None)
                linked_batches[tid, row.pop("batch")] = row
        elif kind == "nvn_predicate_prefix":
            for key in ("attempted", "cpu_backed", "independent", "joined"):
                predicates[key] += number(detail, key)
        elif kind == "nvn_cpu_direct_raw":
            publication["direct_raw_published"] += 1
            bytes_by_kind["direct_raw_published"] += number(detail, "bytes")
        elif kind == "nvn_queue_submit":
            result = word(detail, "result")
            queue["accepted" if result == "Ok(())" else "other"] += 1
            before, locked, returned = (number(detail, key) for key in
                                        ("before_lock_ns", "locked_ns", "returned_ns"))
            if None not in (before, locked, returned) and start <= before <= locked <= returned < end:
                lock_ns.append(locked - before)
                driver_ns.append(returned - locked)
                owner, batch = (number(detail, key) for key in ("owner", "batch"))
                if result == "Ok(())" and owner is not None and batch is not None:
                    submits[owner].append((before, returned, batch, tid))
        elif kind == "nvn_retirement":
            begin, stop, count = (number(detail, k) for k in ("begin_ns", "end_ns", "programs"))
            cause, route = word(detail, "kind"), word(detail, "route")
            if None not in (begin, stop, count, cause, route) and begin <= stop <= ns:
                retired.append((begin, stop, tid, cause, route, count))
        elif kind == "nvn_allocate_memory":
            row = {key: number(detail, key) for key in (
                "heap", "memory_type", "bytes", "begin_ns", "end_ns", "cpu_ns")}
            site = word(detail, "site")
            success = word(detail, "success")
            required = ("heap", "memory_type", "bytes", "begin_ns", "end_ns")
            if (site and success in ("true", "false") and all(row[key] is not None for key in required)
                    and 0 < row["begin_ns"] and start <= row["begin_ns"] <= row["end_ns"] < end):
                allocations.append(dict(site=site, tid=tid, success=success == "true", **row))
        elif kind == "nvn_graphics_pso":
            pso[word(detail, "phase")] += 1
        elif kind == "nvn_cpu_readback":
            if word(detail, "producer_copy") == "true":
                route = "producer_copy"
            elif number(detail, "readback_batch") == 0 and number(detail, "sources") == 0:
                route = "no_new_readback"
            elif word(detail, "producer_copy") == "false" and number(detail, "sources", 0) > 0:
                route = "detached"
            else:
                route = "unclassified"
            publication[route] += 1
            for key in ("raw_bytes", "image_bytes", "proved_bytes"):
                if (value := number(detail, key)) is not None:
                    bytes_by_kind[key] += value
        elif kind == "nvn_stage_preparation":
            stage.append((ns, {k: value for k in (
                "previous_requests", "recipe_hits", "material_hits", "material_builds",
                "material_rows_built", "catalogue_classified_rows", "catalogue_lent_rows",
                "directory_reused", "directory_upload_bytes", "native_catalogue_classified_rows",
                "native_catalogue_lent_rows", "native_material_expanded_rows"
            ) if (value := number(detail, k)) is not None}))
        elif kind == "nvn_program_page":
            storage["allocated_pools"] += 1
            storage["allocated_buffers"] += number(detail, "slots", 0)
        elif kind == "nvn_program_storage":
            storage_lanes[number(detail, "lane")].append((ns, {
                k: value for k in ("previous_requests", "reset_buffers")
                if (value := number(detail, k)) is not None
            }))
        elif kind == "nvn_readback_arena":
            readback_arena.append((ns, {k: value for k in (
                "leases", "requested_bytes", "pooled_pages", "dedicated_leases", "dedicated_bytes"
            ) if (value := number(detail, k)) is not None}))
    linked = defaultdict(Counter)
    for key, row in linked_batches.items():
        if key in issue_cuts:
            stats = linked[issue_cuts[key][1]]
            stats.update(row)
            stats["cuts"] += 1
            stats["recordings_avoided"] += row["linked"] - row["reused"] - row["recorded"]
    return dict(**({"predicate_drive_totals_at_return": predicates} if predicates else {}),
                **({"ordered_material_links": ordered} if ordered else {}),
                **({"linked_encodings_by_cut": linked} if linked else {}),
                **({"command_storage_allocations": storage,
                    "command_storage_lane_interiors": {
                        lane: counter_delta(rows) for lane, rows in storage_lanes.items()
                    }} if storage or storage_lanes else {}),
                window_seconds=(end - start) / 1e9, guest_display=cadence(displayed),
                other_guest_completions=skipped,
                movie_delivery_per_decoder=[cadence(ts) for ts in movies.values()],
                media_completed_spans_ms={k: distribution(v) for k, v in durations.items()},
                native_queue_calls=queue, fully_timed_calls=len(driver_ns),
                queue_lock_ms_sum=sum(lock_ns) / 1e6 if lock_ns else None,
                queue_api_ms_sum=sum(driver_ns) / 1e6 if driver_ns else None,
                memory_driver_calls_by_site=driver_allocations(allocations) or None,
                largest_observed_submit_gaps=largest_submit_gaps(submits, allocations, issue_cuts, retired),
                retirement_completions_in_window=retirement_overlaps(retired, start, end) or None,
                readback_arena_interior=counter_delta(readback_arena),
                issue_cuts=cuts, prefix_programs_by_cut=programs, publication_routes=publication,
                publication_bytes=bytes_by_kind, graphics_pipeline_events=pso,
                shader_stage_interior=counter_delta(stage))


# Join GUI preparation to live cache probes by native executable key, not recipe.
def _graphics_pipelines(run, events):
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


def post_display_pipeline_waits(events, end):
    if end is None:
        return None
    last = max((edge[0] for ns, _, kind, detail in events
                if (edge := guest_boundary(kind, detail, ns)) and edge[1] == "true" and edge[0] <= end),
               default=None)
    if last is None:
        return None
    # Count only paired observations within the tail. A changed blocker at
    # the same cut isn't an issue_ready event for the earlier pipeline.
    blocked, paired = {}, []
    replaced = unmatched = 0
    for ns, _, kind, row in events:
        if kind != "nvn_graphics_pso" or not last <= ns <= end:
            continue
        phase = word(row, "phase")
        cut, pso = number(row, "cut"), number(row, "pso")
        if cut is None or pso is None:
            continue
        if phase == "issue_blocked":
            replaced += int(cut in blocked)
            blocked[cut] = (pso, ns)
        elif phase == "issue_ready":
            prior = blocked.pop(cut, None)
            if prior and prior[0] == pso and ns >= prior[1]:
                paired.append((prior[1], ns))
            else:
                unmatched += 1
    union = prior_end = 0
    for begin, stop in sorted(paired):
        union += max(0, stop - max(begin, prior_end))
        prior_end = max(prior_end, stop)
    return dict(last_display_ns=last, observed_tail_ms=(end-last)/1e6,
                completed_cut_waits=len(paired), covered_wall_ms=union/1e6,
                wait_ms=distribution([(b-a)/1e6 for a, b in paired]),
                unmatched_ready=unmatched, changed_blocker=replaced, open_at_end=len(blocked),
                scope="Observed issue blockers only; excludes unmatched spans. Not CPU or GPU busy time.")


def collect(run, events, overlaps, phases, joined_programs, compiler, end):
    return dict(
        scope="Observed events only. An absent counter or empty population is not a capability or completion claim. "
              "FPS uses first-to-last actual displayed guest completions, not host redraws. "
              "Submit gaps are host API return to next entry among observed successful calls on one owner, not device idle; "
              "allocation totals include only fully observed calls and can overlap across threads.",
        windows={name: host_window(events, interval) for name, interval in overlaps.items()},
        graphics_pipelines=_graphics_pipelines(run, events),
        after_last_display=post_display_pipeline_waits(events, end),
        gpu=profile_phase_gpu.collect(run, phases, joined_programs, compiler))
