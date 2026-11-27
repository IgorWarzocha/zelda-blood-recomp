"""Physical publication work from cumulative samples around displayed endpoints.

Historical complete-packet reuse is reported only when that instrumentation exists.
The sampled counter span is never silently treated as the requested display span.
"""
import bisect

if __package__:
    from ._execution_plans import display_window, fields
else:
    from _execution_plans import display_window, fields

COUNTERS = (
    "lends", "publications", "written_bytes", "initialized_bytes", "allocations",
    "recycled", "budget_declines", "retirement_checks", "retirement_busy",
    "unretained_publications", "unretained_payload_bytes",
)
GAUGES = (
    "retained_charge_bytes", "physical_live_bytes", "physical_live_buffers",
    "retired_slots", "retired_bytes",
)
PACKETS = ("packet_lends", "packet_builds", "indexed_packets")


def _samples(events, kind, counters, gauges, window, optional=(), optional_gauges=()):
    rows, invalid = [], 0
    for time, _, event, detail in events:
        if event != kind:
            continue
        if "[detail_truncated]" in detail:
            invalid += 1
        else:
            rows.append((time, fields(detail)))
    if not rows:
        return dict(available=False, qualified=False, snapshots=0,
                    invalid_snapshots=invalid, reason="no untruncated counter snapshots")
    counters += tuple(key for key in optional if any(key in values for _, values in rows))
    gauges += tuple(key for key in optional_gauges if any(key in values for _, values in rows))
    rows.sort(key=lambda row: row[0])
    times = [time for time, _ in rows]
    start, end = window["start_ns"], window["end_ns"]
    left = max(0, bisect.bisect_right(times, start) - 1)
    right = min(len(rows) - 1, bisect.bisect_left(times, end))
    selected = rows[left:right + 1]
    first_time, first = selected[0]
    last_time, last = selected[-1]
    missing = [key for key in counters + gauges
               if any(key not in values for _, values in selected)]
    resets = [key for key in counters if any(
        key in before and key in after and after[key] < before[key]
        for (_, before), (_, after) in zip(selected, selected[1:]))]
    seconds = (last_time - first_time) / 1e9
    qualified = len(selected) >= 2 and seconds > 0 and not missing and not resets
    delta = {key: last[key] - first[key] for key in counters} if qualified else None
    levels = {}
    for key in gauges:
        values = [row[key] for _, row in selected if key in row]
        if values:
            levels[key] = dict(min=min(values), peak=max(values), end=last.get(key),
                               samples=len(values))
    return dict(
        available=True, qualified=qualified, snapshots=len(selected),
        capture_snapshots=len(rows), invalid_snapshots=invalid,
        first_snapshot_ns=first_time, last_snapshot_ns=last_time,
        snapshot_seconds=seconds, start_offset_ns=first_time - start,
        end_offset_ns=last_time - end,
        brackets_display_window=first_time <= start and last_time >= end,
        snapshots_inside_display_window=sum(start <= time <= end for time, _ in selected),
        first_counters={key: first[key] for key in counters if key in first},
        last_counters={key: last[key] for key in counters if key in last},
        delta=delta,
        per_second={key: value / seconds for key, value in delta.items()} if delta else None,
        gauges=levels, missing_fields=missing, reset_fields=resets,
        scope="nearest_available_edge_snapshots; deltas_and_gauges_cover_actual_snapshot_span",
    )


def _ratio(numerator, denominator):
    return numerator / denominator if denominator else None


def summarize(events, boundaries, display, intervals=None):
    if intervals is not None and intervals < 1:
        raise ValueError("display interval count must be positive")
    window = display_window(boundaries)
    if window is None:
        return dict(window=None, available=False,
                    reason="no initial consecutive displayed interval")
    available_intervals = window["intervals"]
    if intervals is not None and intervals < available_intervals:
        selected = sorted(boundaries)[:intervals + 1]
        window = dict(window, end_ns=selected[-1][0], intervals=intervals,
                      seconds=(selected[-1][0] - selected[0][0]) / 1e9)
    components = _samples(events, "nvn_data_publication", COUNTERS, GAUGES, window,
        ("dormant_nominations", "dormant_reclaimed", "dormant_busy", "dormant_expired",
         "dormant_revoked",
         "dormant_refused", "dormant_index_sweeps", "dormant_storage_sweeps",
         "dormant_control_nominated", "dormant_control_refused",
         "dormant_packet_first_nominated", "dormant_packet_first_refused",
         "dormant_packet_retry_nominated", "dormant_packet_retry_refused",
         "reclaim_retry_recycles"), ("dormant_pending",))
    reasons = tuple("packet_miss_" + reason for reason in (
        "empty", "mutable", "unretained", "code", "layout", "material", "roots",
        "driver", "banks", "windows", "hints", "mapping"))
    sites = ("template_requests", "template_builds", "template_lends", "site_builds",
             "site_lends", "site_returns", "site_interface_lends", "site_evictions")
    historical_packets = any(event == "nvn_stage_template" and "[detail_truncated]" not in detail
                             and ("packet_lends=" in detail or "packet_builds=" in detail)
                             for _, _, event, detail in events)
    packets = (_samples(events, "nvn_stage_template", PACKETS, (), window, reasons + sites)
               if historical_packets else dict(available=False, qualified=False,
                   reason="whole-packet owner counters retired or unavailable in this capture"))
    control_prefix = "control_procedure_"
    control = _samples(events, "nvn_recording_owners", tuple(control_prefix + key for key in (
        "nominated", "lends", "cells_lent", "budget_declines", "device_misses", "length_misses",
        "shape_misses")), tuple(control_prefix + key for key in (
            "pending_cells", "pending_metadata_bytes")), window,
        tuple(control_prefix + key for key in ("receipt_misses", "no_nominee", "recorded_cells", "without_control_cells", "evictions",
            "attempts", "partial_lends", "cells_declined")))
    if control["qualified"]:
        d = control["delta"]
        lends = d[control_prefix + "lends"]
        misses = sum(d[control_prefix + key + "_misses"] for key in ("device", "length", "shape"))
        control["derived"] = dict(nominated_handoff_match_fraction=_ratio(
            lends, d.get(control_prefix + "attempts", lends + misses)))
        if control_prefix + "partial_lends" in d:
            control["derived"]["partial_handoff_fraction"] = _ratio(d[control_prefix + "partial_lends"], lends)
            control["derived"]["recorded_cells_lent_fraction"] = _ratio(
                d[control_prefix + "cells_lent"], d[control_prefix + "recorded_cells"])
    if components["qualified"]:
        d = components["delta"]
        explicit = d["written_bytes"] + d["initialized_bytes"]
        components["derived"] = dict(
            explicit_host_write_bytes=explicit,
            explicit_host_write_bytes_per_second=explicit / components["snapshot_seconds"],
            component_lend_fraction=_ratio(d["lends"], d["lends"] + d["publications"]),
            unretained_publication_fraction=_ratio(d["unretained_publications"], d["publications"]),
            explicit_host_write_bytes_per_publication=_ratio(explicit, d["publications"]),
            allocations_per_publication=_ratio(d["allocations"], d["publications"]),
            recycled_share_of_slot_acquisitions=_ratio(d["recycled"], d["allocations"] + d["recycled"]),
            busy_share_of_retirement_checks=_ratio(d["retirement_busy"], d["retirement_checks"]),
        )
    if packets["qualified"]:
        d = packets["delta"]
        packets["derived"] = dict(
            whole_packet_lend_fraction=_ratio(d["packet_lends"], d["packet_lends"] + d["packet_builds"]),
        )
    return dict(
        window=window, available=components["available"] or packets["available"],
        available_intervals=available_intervals, requested_intervals=intervals,
        components=components, packets=packets, control_procedures=control,
        display_issues=display["display_issues"], display_limits=display["display_limits"],
        notes=[
            "Cumulative rows are snapshots, never additive work records. Publication samples are emitted "
            "at each 1024th component lend or publication; stage samples have their own cadence.",
            "Each family reports its actual snapshot endpoints and signed offsets from the selected "
            "completed-display boundaries. Rates use that snapshot duration, not display intervals. "
            "Outside snapshots bracket an edge when available; otherwise endpoints fall inside it.",
            "Control procedure handoffs concern sealed List products, not stage packets. Pending cell "
            "and metadata gauges cover nominations in the original bounded book; native "
            "publication buffers remain in the component store's existing global charge. No old "
            "List or Context authority is retained by those products. Later captures count partial "
            "per-position handoffs independently of their first whole-list mismatch; these categories "
            "can overlap. Attempts is the denominator when present.",
            "Dormant input nominations are weak and bounded separately. Reclaimed counts original "
            "site products released under physical publication pressure; it is not freed VRAM. "
            "Revoked counts queued weak tickets unlinked at the control receipt's retirement, "
            "as distinct from expired tickets encountered in sweeps. Current submitted "
            "consumers retain their Spans until actual completion.",
            "Where recorded, control nominations are direct retirement attempts. Packet-first "
            "nominations had no prior index refusal for the current registration. Packet-retry "
            "nominations follow an actual refusal, not a deferred first attempt. None of these "
            "counters includes advisory skips while the index is full.",
            *(["Historical whole-packet lends bypass component publication calls; their fractions "
               "have separate populations and potentially different sample spans."]
              if historical_packets else []),
            "written_bytes counts actual changed 32-bit writes, including removed-word clearing and "
            "fallback nonzero words. initialized_bytes counts new aligned buffer zeroing and every "
            "fallback payload zeroing. Their sum is explicit host writes, not measured PCIe traffic.",
            "unretained_payload_bytes is fallback logical payload, already accounted in write and "
            "initialization work. Dedicated allocations/live-buffer gauges exclude fallback arena backing.",
            "retained_charge_bytes is conservative optional storage charge (5 times aligned native "
            "bytes plus 256 per slot), capped at 256MiB; physical_live_bytes follows original Buffer "
            "destruction, including evicted but still physically owned buffers. Neither is whole-process VRAM.",
            "retired slots/bytes include busy and reusable entries, not idle memory. retirement_checks "
            "can inspect one busy slot repeatedly. Gauge peaks are sampled, not exact high-water marks.",
            "Atomic fields are cumulative relaxed loads, not a transactional snapshot. Missing fields, "
            "counter regressions and older instrumentation are unavailable evidence, not zero work. "
            "No input-volume denominator establishes a percentage of all uploads avoided.",
        ],
    )


def report(summary):
    window = summary["window"]
    if window is None:
        print("Publications: unavailable; " + summary["reason"] + ".")
        return
    print(f"Publications: selected completed-display window {window['start_ns']}.."
          f"{window['end_ns']} ns; {window['intervals']} intervals / {window['seconds']:.9f} s.")
    for label in ("components", "packets", "control_procedures"):
        sample = summary[label]
        if not sample["available"]:
            print(f"Publications: {label} unavailable; {sample['reason']}.")
            continue
        print(f"Publications: {label} actual snapshots {sample['first_snapshot_ns']}.."
              f"{sample['last_snapshot_ns']} ns ({sample['snapshot_seconds']:.9f} s, "
              f"{sample['snapshots']} samples); boundary offsets "
              f"{sample['start_offset_ns']} / {sample['end_offset_ns']} ns; "
              f"brackets_display_window={sample['brackets_display_window']}.")
        if sample["qualified"]:
            print(f"Publications: {label} cumulative delta={sample['delta']}; "
                  f"derived={sample['derived']}. Actual snapshot span only.")
        else:
            print(f"Publications: {label} delta unavailable; "
                  f"missing={sample['missing_fields']} regressions={sample['reset_fields']}.")
        if sample["gauges"]:
            print(f"Publications: {label} sampled gauge min/peak/end={sample['gauges']}.")
        if sample["invalid_snapshots"]:
            print(f"Publications: {label} truncated capture snapshots={sample['invalid_snapshots']}.")
    if summary["packets"]["available"]:
        print("Publications: historical component and whole-packet lends have separate populations.")
    print("Publications: explicit host writes = written + initialized; fallback payload is already included. "
          "Retired bytes include busy storage; gauge peaks are sampled; no measured PCIe traffic.")
    if summary["display_issues"] or summary["display_limits"]:
        print(f"Publications: display restrictions; issues={summary['display_issues']} "
              f"limits={summary['display_limits']}.")
