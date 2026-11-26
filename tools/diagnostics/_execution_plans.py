"""Compiled-plan admissions inside an exact successful-display interval.

These are logical preparation occurrences and sampled cumulative counters,
not completed native/GPU draws or GPU execution time.
"""
import re

PLAN_FIELDS = ("steps", "draws", "other_launches", "boundary_calls")
COUNTERS = {
    "nvn_launch_plan": (
        ("requests", "planned", "binding_hits", "binding_builds", "binding_schema_lends",
         "watch_requests", "watch_owners", "deferred", "evicted", "unretained"),
        ("entries", "host_bytes", "heap_bytes"),
    ),
    "nvn_stage_template": (
        ("template_requests", "template_builds", "template_lends", "source_program_builds",
         "source_program_lends", "invocation_captures", "executable_hits", "executable_builds"),
        ("program_live_bytes", "program_peak_bytes"),
    ),
}
INPUT_EFFECTS = ("input_effects", "input_operands", "input_ranges")
INDEXED = ("indexed_packets", "indexed_material_lends", "sparse_banks",
           "sparse_dense_bytes", "sparse_words", "root_upload_bytes")


def fields(detail):
    return {key: int(value) for key, value in re.findall(r"\b(\w+)=(\d+)\b", detail)}


def display_window(boundaries):
    ordered = sorted(boundaries)
    if not ordered or ordered[0][1:] != ("true", "capture_start"):
        return None
    left = right = ordered[0][0]
    intervals = 0
    for time, displayed, _ in ordered[1:]:
        if displayed != "true" or time <= right:
            break
        right = time
        intervals += 1
    if not intervals:
        return None
    return dict(start_ns=left, end_ns=right, intervals=intervals,
                seconds=(right-left) / 1e9, scope="initial_consecutive_displayed_intervals")


def sampled_delta(rows, counters, gauges, optional=()):
    if not rows:
        return dict(snapshots=0, available=False)
    first_time, first = rows[0]
    last_time, last = rows[-1]
    missing = [key for key in counters + gauges if key not in first or key not in last]
    resets = [key for key in counters if key in first and key in last and last[key] < first[key]]
    qualified = len(rows) >= 2 and not missing and not resets
    # Sparse-bank, root-upload and binding counters belonged to different
    # producer generations. Each optional counter owns its own two endpoints.
    present = [key for key in optional if key in first or key in last]
    incomplete = [key for key in present if key not in first or key not in last]
    optional_resets = [key for key in present if key not in incomplete and last[key] < first[key]]
    measured = list(counters) + [
        key for key in present if key not in incomplete and key not in optional_resets
    ]
    return dict(
        available=True, snapshots=len(rows), qualified=qualified,
        first_snapshot_ns=first_time, last_snapshot_ns=last_time,
        snapshot_seconds=(last_time-first_time) / 1e9,
        delta={key: last[key]-first[key] for key in measured} if qualified else None,
        last_gauges={key: last[key] for key in gauges if key in last},
        missing_fields=missing, reset_fields=resets,
        **(dict(incomplete_optional=incomplete, reset_optional=optional_resets)
           if incomplete or optional_resets else {}),
        scope="first_to_last_counter_snapshot_inside_display_window",
    )


def summarize(events, boundaries, display):
    window = display_window(boundaries)
    if window is None:
        return dict(window=None, available=False, reason="no initial consecutive displayed interval")
    start, end = window["start_ns"], window["end_ns"]
    rows = []
    invalid = 0
    sampled = {kind: [] for kind in COUNTERS}
    for time, _, kind, detail in events:
        if not start <= time < end:
            continue
        if kind == "nvn_execution_plan":
            values = fields(detail)
            if all(key in values for key in PLAN_FIELDS) and "[detail_truncated]" not in detail:
                rows.append(values)
            else:
                invalid += 1
        elif kind in sampled:
            sampled[kind].append((time, fields(detail)))
    totals = {key: sum(row[key] for row in rows) for key in PLAN_FIELDS}
    launches = totals["draws"] + totals["other_launches"]
    samples_available = bool(rows) and all(
        "sample_operations" in row and row["sample_operations"] <= row["other_launches"]
        for row in rows
    )
    if samples_available:
        totals["sample_operations"] = sum(row["sample_operations"] for row in rows)
        totals["stateful_fallback_launches"] = totals["other_launches"] - totals["sample_operations"]
    return dict(
        window=window, available=bool(rows), valid_events=len(rows), invalid_events=invalid,
        display_issues=display["display_issues"], display_limits=display["display_limits"],
        totals=totals,
        per_display_interval={key: value/window["intervals"] for key, value in totals.items()},
        supported_draw_share_of_plan_launches=totals["draws"]/launches if launches else None,
        sample_operations_available=samples_available,
        typed_operation_share_of_plan_launches=(
            (totals["draws"] + totals["sample_operations"]) / launches
            if launches and samples_available else None
        ),
        native=summarize_counters("nvn_launch_plan", sampled["nvn_launch_plan"]),
        stages=summarize_counters("nvn_stage_template", sampled["nvn_stage_template"]),
        scope=(
            "Event timestamps are clipped to [start_ns,end_ns) from original completed display "
            "timestamps. Draws are logical operations declared by admitted supported plans, including "
            "empty/disabled/predicated draws; they are not issued GPU draws. Other launches include "
            "typed Samples operations when that field is present; the remaining launches use "
            "stateful fallbacks. Missing sample instrumentation leaves that split unavailable. "
            "Boundary calls retain opaque transactions. Static native-only lists are outside this "
            "denominator. Sampled deltas cover their own reported endpoints, "
            "not the entire display interval; ordered native binding can lag preparation."
        ),
    )


def summarize_counters(kind, rows):
    counters, gauges = COUNTERS[kind]
    optional = INPUT_EFFECTS + ("input_hits", "input_builds") if kind == "nvn_launch_plan" else INDEXED
    return sampled_delta(rows, counters, gauges, optional)


def report(summary):
    window = summary["window"]
    if window is None:
        print("Execution plans: unavailable; " + summary["reason"] + ".")
        return
    print(
        f"Execution plans: exact display window {window['start_ns']}..{window['end_ns']} ns; "
        f"{window['intervals']} intervals / {window['seconds']:.9f} s."
    )
    if not summary["available"]:
        print("Execution plans: no coverage events in this window; supported-path use is unmeasured.")
    else:
        totals = summary["totals"]
        per_frame = summary["per_display_interval"]
        sample_split = (
            f"typed_samples={totals['sample_operations']} "
            f"stateful_fallback_launches={totals['stateful_fallback_launches']} "
            f"(per display {per_frame['sample_operations']:.2f} / "
            f"{per_frame['stateful_fallback_launches']:.2f}); "
            if summary["sample_operations_available"] else "sample/fallback split unavailable; "
        )
        print(
            f"Execution plans: runs={summary['valid_events']} supported_draw_operations={totals['draws']} "
            f"other_launches={totals['other_launches']} boundary_calls={totals['boundary_calls']}; "
            f"per display {per_frame['draws']:.2f} / {per_frame['other_launches']:.2f} / "
            f"{per_frame['boundary_calls']:.2f}; {sample_split}Logical admissions, not GPU draw counts; "
            "static native-only lists excluded."
        )
    if summary["invalid_events"] or summary["display_issues"] or summary["display_limits"]:
        print(
            f"Execution plans: restricted coverage; invalid_events={summary['invalid_events']} "
            f"display_issues={summary['display_issues']} display_limits={summary['display_limits']}."
        )
    for label in ("native", "stages"):
        sample = summary[label]
        if sample["available"] and sample["qualified"]:
            print(
                f"Execution plans: {label} cumulative delta over snapshots "
                f"{sample['first_snapshot_ns']}..{sample['last_snapshot_ns']} ns "
                f"({sample['snapshots']} samples): {sample['delta']}; "
                f"last gauges={sample['last_gauges']}. Sample endpoints and binding phase lag apply."
            )
            if sample.get("incomplete_optional") or sample.get("reset_optional"):
                print(f"Execution plans: {label} optional counters missing an endpoint="
                      f"{sample['incomplete_optional']}, reset={sample['reset_optional']}.")
        elif sample["available"]:
            print(f"Execution plans: {label} counter delta unavailable: {sample}.")
