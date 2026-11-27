#!/usr/bin/env python3
"""Compare host capacity on equal initial successful-display intervals."""
import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
from statistics import median

from _execution_plans import display_window, fields, sampled_delta
from frame_causal import guest_boundary, guest_display, word

TOTALS = {
    "nvn_command_window": ("admitted", "compute", "recorded", "waits", "capacity_waits",
                           "operation_seals"),
    "nvn_link_recording": ("jobs", "inline_jobs", "issuer_claims", "record_service_ns",
                           "ordered_join_ns", "full_window", "full_window_claims",
                           "full_window_claim_ns", "full_window_join_ns",
                           "fragment_capacity_cuts", "operation_capacity_cuts"),
    "nvn_ordered_batch": ("logical", "physical", "recorded", "fused_members",
                          "tape_recorded", "tape_reused", "tape_draws", "generated_draws",
                          "render_scopes", "sample_reports", "timestamp_outputs", "sample_resets"),
    "nvn_command_chain_submit": ("issued_programs", "program_commands", "generated_commands"),
    "nvn_graphics_transfer_retirement": ("physical_owners",),
}
PEAKS = {
    "nvn_command_window": ("peak_launches", "peak_entries", "peak_entry_slot_bytes"),
    "nvn_link_recording": ("peak_pending_jobs", "peak_owned_input_bytes", "max_group_operations"),
    "nvn_ordered_batch": ("max_group_members", "tape_cache_idle_bytes"),
    "nvn_issue_cut": ("programs", "reservation_ends", "retained_prefixes", "ready_slot_bytes"),
    "nvn_data_publication": ("retained_charge_bytes", "physical_live_bytes"),
    "nvn_preparation_capacity": ("jobs", "peak_jobs", "upload_payload_bytes",
                                 "peak_upload_payload_bytes"),
}
COUNTERS = {
    "nvn_preparation_capacity": ("full_admissions",),
    "nvn_data_publication": ("budget_declines", "unretained_publications", "allocations"),
}
SELECTED = TOTALS.keys() | PEAKS.keys() | COUNTERS.keys() | {"nvn_retirement", "nvn_tile_alias_window"}


def acceptance_row(kind, detail):
    return (kind in ("nvn_command_chain_submit", "nvn_link_recording")
            or (kind == "nvn_tile_alias_window" and word(detail, "stage") == "accepted"))


def receipt_key(row):
    if row.get("timeline") and row.get("batch") and row.get("accepted_ns"):
        return row["timeline"], row["batch"]
    return None


def depth_routes(selected, start, end, frontiers):
    """Count each accepted D32 execution, joining only its original physical timeline."""
    costs = ("required_bytes", "selected_bytes", "chunks", "depth_overwrite_rects", "full_preservation_windows",
             "image_copy_in_bytes", "image_copy_out_bytes", "old_image_seed_bytes", "tile_dispatches")
    plans, accepted = {}, []
    planned_in_window = 0
    legacy_rows = 0
    for now, kind, detail in selected:
        if now >= end:
            break
        if kind == "nvn_tile_alias_window":
            row = fields(detail)
            route_id = row.get("route_id")
            if not route_id:
                continue
            stage = word(detail, "stage")
            if stage == "native_plan":
                planned_in_window += int(now >= start)
                reverse, route, alternative, decline = (word(detail, key) for key in
                                                        ("reverse", "route", "alternative", "sparse_decline"))
                if (reverse in ("true", "false") and route and alternative and decline
                        and all(key in row for key in costs)):
                    group = ("export" if reverse == "true" else "import", route, alternative, decline)
                    plans[route_id] = (group, {key: row[key] for key in costs})
            elif stage == "accepted" and now >= start:
                if key := receipt_key(row):
                    accepted.append((route_id, *key))
                else:
                    legacy_rows += 1
    if not plans and not accepted and not legacy_rows:
        return None
    phases = {"accepted": defaultdict(Counter), "physically_completed_by_window_end": defaultdict(Counter)}
    missing = Counter()
    for route_id, timeline, batch in accepted:
        for phase, groups in phases.items():
            if phase != "accepted" and frontiers.get(timeline, 0) < batch:
                continue
            if route_id not in plans:
                missing[phase] += 1
                continue
            route, values = plans[route_id]
            groups[route].update(values)
            groups[route]["transfer_occurrences"] += 1
    if legacy_rows and not accepted:
        return dict(plans_in_window=planned_in_window, accepted_occurrences=None,
                    legacy_acceptance_rows_by_emission=legacy_rows)
    return dict(plans_in_window=planned_in_window, accepted_occurrences=len(accepted),
                legacy_acceptance_rows_by_emission=legacy_rows,
                accepted_without_retirement_frontier=sum(t not in frontiers for _, t, _ in accepted),
                **{phase: dict(missing_plan_details=missing[phase],
                               routes=[dict(direction=d, route=r, alternative=a, sparse_decline=s, **counts)
                                       for (d, r, a, s), counts in sorted(groups.items())])
                   for phase, groups in phases.items()})


def capture(path):
    header, footer = "", None
    boundaries, selected = [], []
    with path.open() as data:
        for line in data:
            if line.startswith("#"):
                if line.startswith("# capture_end "):
                    footer = line
                elif not header:
                    header = line
                continue
            columns = line.split("\t", 3)
            if len(columns) != 4:
                continue
            timestamp, _, kind, detail = columns
            now = int(timestamp)
            if boundary := guest_boundary(kind, detail, now):
                boundaries.append(boundary)
            wait = kind in ("span_begin", "span_end") and word(detail, "kind") == "nvn_realization_wait"
            if (kind in SELECTED or wait) and "[detail_truncated]" not in detail:
                # Read the whole file before sorting: a member may report after
                # the window ends although its queue call succeeded inside it.
                if acceptance_row(kind, detail):
                    row = fields(detail)
                    if receipt_key(row):
                        now = row["accepted_ns"]
                selected.append((now, kind, detail))
    return (sorted(boundaries), sorted(selected),
            guest_display(boundaries, header, footer))


def summarize(receipt, intervals):
    boundaries, selected, display = receipt
    window = display_window(boundaries[:intervals + 1])
    start, end = window["start_ns"], window["end_ns"]
    rows = defaultdict(list)
    cuts, retire = Counter(), Counter()
    terminal = Counter()
    legacy_receipt_rows = Counter()
    frontiers = {}
    wait_begins, wait_ends = {}, {}
    for now, kind, detail in selected:
        if now >= end:
            break
        if kind == "nvn_graphics_transfer_retirement":
            row = fields(detail)
            if row.get("timeline") and "completed" in row:
                timeline = row["timeline"]
                frontiers[timeline] = max(frontiers.get(timeline, 0), row["completed"])
        if now < start:
            continue
        values = fields(detail)
        rows[kind].append((now, values))
        if acceptance_row(kind, detail) and not receipt_key(values):
            legacy_receipt_rows[kind] += 1
        if kind == "nvn_issue_cut":
            cuts[word(detail, "cause") or "unknown"] += 1
        elif kind == "nvn_link_recording":
            if receipt_key(values) and (disposition := word(detail, "terminal_recorded")):
                terminal[disposition] += 1
        elif kind == "nvn_retirement":
            key = (word(detail, "kind") or "unknown", word(detail, "route") or "unknown")
            retire[":".join(key)] += values.get("programs", 0)
        elif kind == "span_begin" and "id" in values:
            wait_begins[values["id"]] = (now, word(detail, "cut"), values)
        elif kind == "span_end" and "id" in values:
            wait_ends[values["id"]] = now
    complete_waits = [((wait_ends[serial] - now), cut, row)
                      for serial, (now, cut, row) in wait_begins.items()
                      if serial in wait_ends and wait_ends[serial] >= now]
    capacity = [(elapsed, row) for elapsed, cut, row in complete_waits if cut == "false"]
    accepted = {key for _, row in rows["nvn_command_chain_submit"] if (key := receipt_key(row))}
    missing_frontier = sum(timeline not in frontiers for timeline, _ in accepted)
    finished = sum(batch <= frontiers.get(timeline, 0) for timeline, batch in accepted)
    totals = {}
    peaks = {}
    for names, result, statistic in ((TOTALS, totals, sum), (PEAKS, peaks, max)):
        for kind, keys in names.items():
            result[kind] = {}
            for key in keys:
                values = [row[key] for _, row in rows[kind] if key in row]
                result[kind][key] = statistic(values) if values else None
    gaps = [b[0] - a[0] for a, b in zip(boundaries[:intervals], boundaries[1:intervals + 1])]
    return dict(window=window, fps=intervals / window["seconds"],
                display_gap_ms=dict(median=median(gaps) / 1e6, max=max(gaps) / 1e6),
                display_issues=display["display_issues"], display_limits=display["display_limits"],
                issue_cuts=cuts, observed_accepted_chains=len(accepted) if accepted else None,
                d32_routes_on_acceptance_in_window=depth_routes(selected, start, end, frontiers),
                observed_completed_chains=finished if len(accepted) > missing_frontier else None,
                accepted_chains_without_retirement_frontier=missing_frontier if accepted else None,
                observed_timeline_frontiers=frontiers,
                legacy_receipt_rows_by_emission=legacy_receipt_rows,
                terminal_recording_on_accepted_cuts=dict(
                    dispositions={key: terminal[key] for key in (
                        "worker", "issuer_claim", "inline_full_window", "inline_no_pool",
                        "inline_ordered_state", "no_pending")},
                    pool_offers=terminal["worker"] + terminal["issuer_claim"],
                    completed_recordings=sum(terminal.values()) - terminal["no_pending"],
                ) if terminal else None,
                realization_waits=dict(complete=len(complete_waits),
                    unmatched_begins=len(wait_begins) - len(complete_waits),
                    capacity_completed=len(capacity),
                    capacity_wall_ns=sum(elapsed for elapsed, _ in capacity),
                    capacity_peak_wait_ns=max((elapsed for elapsed, _ in capacity), default=None),
                    capacity_peak_wait_entries=max((row.get("pending_entries", 0)
                                                    for _, row in capacity), default=None)),
                retired_by_route=retire, rows={kind: len(rows[kind]) for kind in sorted(SELECTED)},
                totals=totals, peaks=peaks, sampled={kind: sampled_delta(rows[kind], keys, ())
                    for kind, keys in COUNTERS.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path, help="control frame-causal.tsv")
    parser.add_argument("wide", type=Path, help="wide frame-causal.tsv")
    args = parser.parse_args()
    captures = [capture(path) for path in (args.control, args.wide)]
    windows = [display_window(receipt[0]) for receipt in captures]
    if any(window is None for window in windows):
        parser.error("both traces need an initial consecutive successful-display interval")
    common = min(window["intervals"] for window in windows)
    print(json.dumps(dict(common_display_intervals=common,
                          control=summarize(captures[0], common),
                          wide=summarize(captures[1], common)), indent=2, sort_keys=True))
