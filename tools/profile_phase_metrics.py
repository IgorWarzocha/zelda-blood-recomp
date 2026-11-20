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


def host_window(events, bounds):
    if bounds is None:
        return None
    start, end = bounds
    displayed, skipped, queue, lock_ns, driver_ns = [], Counter(), Counter(), [], []
    movies, spans, durations = defaultdict(list), {}, defaultdict(list)
    cuts, programs, publication, bytes_by_kind = Counter(), Counter(), Counter(), Counter()
    pso, predicates, stage = Counter(), Counter(), []
    storage, storage_lanes = Counter(), defaultdict(list)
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
            cuts[reason] += 1
            programs[reason] += number(detail, "programs")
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
    return dict(**({"predicate_drive_totals_at_return": predicates} if predicates else {}),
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
                issue_cuts=cuts, prefix_programs_by_cut=programs, publication_routes=publication,
                publication_bytes=bytes_by_kind, graphics_pipeline_events=pso,
                shader_stage_interior=counter_delta(stage))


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
              "FPS uses first-to-last actual displayed guest completions, not host redraws; gaps outside those edges are unmeasured.",
        windows={name: host_window(events, interval) for name, interval in overlaps.items()},
        after_last_display=post_display_pipeline_waits(events, end),
        gpu=profile_phase_gpu.collect(run, phases, joined_programs, compiler))
