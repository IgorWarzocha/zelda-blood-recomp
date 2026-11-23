"""Accepted generated work and native primaries in completed display intervals.

DGC executions can share one retained whole-programme primary. Admission counters,
first-record/replay writes and physical command buffers have separate owners.
"""
if __package__:
    from ._execution_plans import display_window, fields
else:
    from _execution_plans import display_window, fields

REQUIRED = ("generated_candidates", "generated_regions", "generated_draws",
            "generated_new_regions", "generated_new_draws")
TAPE_REQUIRED = ("tape_recorded", "tape_reused", "tape_draws", "tape_ops",
                 "tape_input_bytes", "tape_written_bytes", "tape_capability",
                 "tape_operation", "tape_arguments", "tape_storage", "tape_diagnostic",
                 "tape_window", "tape_no_draw", "tape_no_clock", "tape_generated_decline")
CHAIN_REQUIRED = ("original_programs", "issued_programs", "program_commands",
                  "generated_commands", "probe_commands")

TAPE_BYTES = ("tape_record_input_bytes", "tape_record_written_bytes",
              "tape_replay_input_bytes", "tape_replay_written_bytes")
TAPE_CACHE = ("tape_cache_empty", "tape_cache_shape", "tape_cache_graphics",
              "tape_cache_counter", "tape_cache_scope", "tape_cache_copy", "tape_cache_busy",
              "tape_cache_evicted", "tape_cache_returned", "tape_cache_unretained")
TAPE_RETIRE = ("tape_cache_expired", "tape_cache_physical_returns", "tape_expired_pipeline",
               "tape_expired_heap", "tape_expired_view", "tape_expired_rate", "tape_expired_copy")
TAPE_GAUGES = ("tape_cache_idle_bytes", "tape_cache_largest_bytes", "tape_cache_live_templates")
TAPE_FIXED = ("tape_cache_fixed_bytes",)


def _totals(rows, names, intervals):
    if not rows:
        return dict(missing_fields=list(names), totals={}, per_display_interval={})
    missing = [key for key in names if any(key not in row for row in rows)]
    totals = {key: sum(row[key] for row in rows) for key in names if key not in missing}
    return dict(missing_fields=missing, totals=totals,
                per_display_interval={key: value / intervals for key, value in totals.items()})


def _tapes(rows, legacy, invalid, intervals):
    extras = tuple(key for key in TAPE_BYTES + TAPE_CACHE + TAPE_RETIRE if any(key in row for row in rows))
    result = dict(available=bool(rows), qualified=bool(rows) and not legacy and not invalid,
                  valid_batches=len(rows), batches_without_tape_fields=legacy,
                  invalid_batches=invalid, **_totals(rows, TAPE_REQUIRED + extras, intervals))
    result["qualified"] &= not result["missing_fields"]
    # Older events aggregate initial publication charges and changed replay writes.
    # Mixed batches cannot assign those bytes to either path retrospectively.
    buckets = {key: dict(batches=0, recorded=0, reused=0, input_bytes=0, written_bytes=0)
               for key in ("first_record_only", "replay_only", "mixed")}
    for row in rows:
        new, reused = row["tape_recorded"], row["tape_reused"]
        if not new and not reused:
            continue
        kind = "mixed" if new and reused else "first_record_only" if new else "replay_only"
        bucket = buckets[kind]
        bucket["batches"] += 1
        bucket["recorded"] += new
        bucket["reused"] += reused
        bucket["input_bytes"] += row["tape_input_bytes"]
        bucket["written_bytes"] += row["tape_written_bytes"]
    totals = result["totals"]
    records = totals["tape_recorded"] + totals["tape_reused"] if rows else 0
    supplied = totals["tape_input_bytes"] if rows else 0
    written = totals["tape_written_bytes"] if rows else 0
    explicit = bool(rows) and all(key in row for row in rows for key in TAPE_BYTES)
    split = None
    if explicit:
        explicit = all(row["tape_record_input_bytes"] + row["tape_replay_input_bytes"]
                       == row["tape_input_bytes"]
                       and row["tape_record_written_bytes"] + row["tape_replay_written_bytes"]
                       == row["tape_written_bytes"] for row in rows)
        if explicit:
            split = {path: {name: totals[f"tape_{path}_{name}"]
                            for name in ("input_bytes", "written_bytes")}
                     for path in ("record", "replay")}
    retained = bool(rows) and all(key in row for row in rows for key in TAPE_CACHE + TAPE_GAUGES)
    result.update(
        replay_share=totals["tape_reused"] / records if records else None,
        host_written_share=written / supplied if supplied else None,
        unchanged_input_bytes=supplied - written if rows else None,
        unchanged_input_bytes_scope="exact" if explicit else "lower_bound",
        byte_attribution=dict(
            exact_path_counters=explicit, by_path=split,
            complete_split_available=result["qualified"] and (explicit or not buckets["mixed"]["batches"]),
            batches=buckets if rows else None,
            accounting=("exact_changed_writes" if explicit
                        else "initial_payload_charge_plus_exact_replay_writes"),
            scope=("Input bytes are the full record/count/table payload on first linked use. "
                   "Current counters separate exact initial writes from changed replay writes. "
                   "Older first-record charges are upper bounds when a generic stream already "
                   "contains unchanged bytes; replay-only batch writes remain exact. Older mixed "
                   "batches do not expose the per-path split. These are host publications, "
                   "not GPU memory traffic.")),
        retention=dict(
            available=retained,
            counters={key: totals[key] for key in TAPE_CACHE + TAPE_RETIRE if key in totals},
            gauge_peaks={key: max(row[key] for row in rows) for key in TAPE_GAUGES + TAPE_FIXED
                         if rows and all(key in row for row in rows)},
            scope=("Misses classify the nearest live template in a source/pipeline/operation "
                   "bucket. Copy-address variants share a bucket but still require exact native "
                   "operands. Empty can mean a changed group/pipeline or no retained candidate. "
                   "Busy means an identical template is still owned by an invocation, not proof "
                   "the GPU is busy. Return/eviction/oversize deltas arrive at the next eligible "
                   "admission and can lag retirement. Expired counts permanently dead fixed operands. "
                   "Expiration classes can overlap within one template. Fixed-byte gauge charges shared "
                   "physical view/pass owners once across idle templates, including native-object "
                   "estimates and exact private rate-image allocations. Physical returns release an "
                   "exclusive completed tape before heavy source reclamation. "
                   "Gauge values are peaks, never per-display sums.")),
        boundary=("Tape counters are charged on first linked use of each physical Program encoding. "
                  "A tape can contain many DGC executions, pipeline changes and original observations "
                  "inside one primary. Reusing the exact same immutable Encoding does not claim "
                  "another host input write. Declines count attempted programmes, not draws."))
    return result


def _chains(rows, invalid, intervals):
    result = dict(available=bool(rows), qualified=bool(rows) and not invalid,
                  accepted_submits=len(rows), invalid_submits=invalid,
                  **_totals(rows, CHAIN_REQUIRED, intervals))
    totals = result["totals"]
    result.update(
        primary_commands=totals["program_commands"] if rows else None,
        generated_primary_commands=totals["generated_commands"] if rows else None,
        extra_primary_commands=(totals["program_commands"] - totals["issued_programs"]
                                if rows else None),
        primary_commands_per_issued_program=(totals["program_commands"] / totals["issued_programs"]
                                            if rows and totals["issued_programs"] else None),
        boundary=("Every accepted Device submit in the same original display interval. "
                  "Original programmes are submit inputs; issued programmes include image "
                  "initialisation, selected window cuts and semantic query-ledger reductions. "
                  "Primary commands flatten those issued programmes before endpoint probe markers. "
                  "Generated primary commands contain DGC and can contain multiple generated executions. "
                  "Probe commands are reported separately. Enqueue fault and epoch auxiliaries "
                  "are outside these counters. This submit domain also includes helpers outside "
                  "ordered-batch events, so it is not a one-for-one generated-execution denominator."))
    return result


def summarize(events, boundaries, display, intervals=None):
    window = display_window(boundaries)
    if window is None:
        return dict(window=None, available=False,
                    reason="no initial consecutive displayed interval")
    available_intervals = window["intervals"]
    if intervals is not None and intervals < available_intervals:
        selected = sorted(boundaries)[:intervals + 1]
        window = dict(window, end_ns=selected[-1][0], intervals=intervals,
                      seconds=(selected[-1][0] - selected[0][0]) / 1e9)
    start, end = window["start_ns"], window["end_ns"]
    rows, legacy, invalid = [], 0, 0
    tapes, tape_legacy, tape_invalid = [], 0, 0
    chains, chain_invalid = [], 0
    for time, _, kind, detail in events:
        if not start <= time < end:
            continue
        if kind not in ("nvn_ordered_batch", "nvn_command_chain_submit"):
            continue
        values = fields(detail)
        truncated = "[detail_truncated]" in detail
        if kind == "nvn_command_chain_submit":
            if truncated or any(key not in values for key in CHAIN_REQUIRED):
                chain_invalid += 1
            else:
                chains.append(values)
            continue
        if not any(key.startswith("generated_") for key in values):
            legacy += 1
        elif truncated or any(key not in values for key in REQUIRED):
            invalid += 1
        else:
            rows.append(values)
        if not any(key.startswith("tape_") for key in values):
            tape_legacy += 1
        elif (truncated or any(key not in values for key in TAPE_REQUIRED)
              or values["tape_written_bytes"] > values["tape_input_bytes"]):
            tape_invalid += 1
        else:
            tapes.append(values)
    found = set().union(*(row.keys() for row in rows)) if rows else set()
    names = sorted(key for key in found if key.startswith("generated_"))
    return dict(
        window=window, available=bool(rows), available_intervals=available_intervals,
        requested_intervals=intervals, valid_batches=len(rows),
        batches_without_region_fields=legacy, invalid_batches=invalid,
        **_totals(rows, names, window["intervals"]),
        tapes=_tapes(tapes, tape_legacy, tape_invalid, window["intervals"]),
        command_chains=_chains(chains, chain_invalid, window["intervals"]),
        display_issues=display["display_issues"], display_limits=display["display_limits"],
        boundary=(
            "Events are clipped to original completed guest-display endpoints. Generated regions "
            "are DGC execution occurrences, which can share a whole-tape primary. Accepted draws "
            "include reuse, not GPU completions or predicate outcomes. New-region/new-draw counts "
            "describe first linked use of a Program encoding and can include retained commands. "
            "Native-recorded/native-reused counts describe island or whole-tape primary templates "
            "on that first linked use, not repeated issue of the same Program. Argument records, "
            "host writes, primary command buffers and physical completion remain separate. "
            "Missing fields or older instrumentation are unavailable, not zero."),
    )


def report(summary):
    if summary["window"] is None:
        print("Generated regions: unavailable; " + summary["reason"] + ".")
        return
    if not summary["available"]:
        print("Generated regions: no qualified DGC coverage in this display interval; "
              "hardware support alone does not establish use.")
    else:
        totals = summary["totals"]
        window = summary["window"]
        regions, draws = totals["generated_regions"], totals["generated_draws"]
        print(f"Generated regions: {regions} accepted DGC executions and {draws} draws over "
              f"{window['intervals']} completed display intervals; "
              f"{draws / regions if regions else 0:.2f} draws per execution. "
              "Executions can share one primary; acceptance does not prove GPU completion.")
        print("Generated regions: " + " ".join(
            f"{key.removeprefix('generated_')}={value}" for key, value in totals.items()
            if key not in ("generated_regions", "generated_draws")))
        if (summary["batches_without_region_fields"] or summary["invalid_batches"]
                or summary["missing_fields"]):
            print("Generated regions: incomplete batch coverage; "
                  f"legacy={summary['batches_without_region_fields']} "
                  f"invalid={summary['invalid_batches']} missing={summary['missing_fields']}.")
    tapes = summary["tapes"]
    if tapes["available"]:
        print("Generated regions: whole tapes " + " ".join(
            f"{key.removeprefix('tape_')}={value}" for key, value in tapes["totals"].items()))
        accounting = tapes["byte_attribution"]
        print("Generated regions: tape publication accounting=" + accounting["accounting"] +
              f" unchanged_payload={tapes['unchanged_input_bytes']} " +
              tapes["unchanged_input_bytes_scope"] + "; per-path bytes=" + str(accounting["by_path"]) +
              "; batch attribution=" + str(accounting["batches"]) +
              ". Mixed older batches remain unattributed; GPU traffic is not measured here.")
        if tapes["retention"]["available"]:
            print("Generated regions: tape retention " + " ".join(
                f"{key.removeprefix('tape_cache_')}={value}"
                for key, value in tapes["retention"]["counters"].items()) +
                "; gauge peaks=" + str(tapes["retention"]["gauge_peaks"]))
    if not tapes["qualified"]:
        print("Generated regions: tape coverage unavailable or partial; "
              f"valid={tapes['valid_batches']} legacy={tapes['batches_without_tape_fields']} "
              f"invalid={tapes['invalid_batches']}.")
    chains = summary["command_chains"]
    if chains["available"]:
        print("Generated regions: native primaries " + " ".join(
            f"{key}={value}" for key, value in chains["totals"].items()) +
            f" extra_primary_commands={chains['extra_primary_commands']}; "
            "programme primaries exclude probe, fault and epoch auxiliary commands. "
            "DGC execution count is not a primary command count.")
    if not chains["qualified"]:
        print("Generated regions: primary-chain coverage unavailable or partial; "
              f"valid_submits={chains['accepted_submits']} invalid={chains['invalid_submits']}.")
