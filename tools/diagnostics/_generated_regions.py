"""Accepted native generated regions within original completed display intervals.

Region occurrences describe commands accepted by the native issue path.
They are not executed shader instructions or proof that a predicate was true.
"""
if __package__:
    from ._execution_plans import display_window, fields
else:
    from _execution_plans import display_window, fields

REQUIRED = ("generated_candidates", "generated_regions", "generated_draws",
            "generated_new_regions", "generated_new_draws")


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
    for time, _, kind, detail in events:
        if kind != "nvn_ordered_batch" or not start <= time < end:
            continue
        values = fields(detail)
        if not any(key.startswith("generated_") for key in values):
            legacy += 1
        elif "[detail_truncated]" in detail or any(key not in values for key in REQUIRED):
            invalid += 1
        else:
            rows.append(values)
    found = set().union(*(row.keys() for row in rows)) if rows else set()
    names = sorted(key for key in found if key.startswith("generated_"))
    missing = [key for key in names if any(key not in row for row in rows)]
    totals = {key: sum(row[key] for row in rows)
              for key in names if key not in missing}
    return dict(
        window=window, available=bool(rows), available_intervals=available_intervals,
        requested_intervals=intervals, valid_batches=len(rows),
        batches_without_region_fields=legacy, invalid_batches=invalid,
        missing_fields=missing, totals=totals,
        per_display_interval={key: value / window["intervals"]
                              for key, value in totals.items()},
        display_issues=display["display_issues"], display_limits=display["display_limits"],
        boundary=(
            "Batch events inside original completed guest-display endpoints. "
            "Generated regions and draws are accepted physical occurrences, including reuse, "
            "not GPU completions or predicate outcomes. New-region and new-draw counts describe "
            "first linked use of a Program encoding and can include retained draw bodies. "
            "Native-recorded and native-reused counts describe draw-body primaries on that "
            "first linked use, not whole-Program reuse. Argument bytes, slot leases and "
            "logical draw admissions remain separate. "
            "Missing fields or older instrumentation are unavailable, not zero."
        ),
    )


def report(summary):
    if summary["window"] is None:
        print("Generated regions: unavailable; " + summary["reason"] + ".")
        return
    if not summary["available"]:
        print("Generated regions: no qualified coverage in this display interval; "
              "hardware support alone does not establish use.")
        return
    totals = summary["totals"]
    window = summary["window"]
    regions = totals["generated_regions"]
    draws = totals["generated_draws"]
    print(f"Generated regions: {regions} accepted regions and {draws} draws over "
          f"{window['intervals']} completed display intervals; "
          f"{draws / regions if regions else 0:.2f} draws per region. "
          "Accepted native occurrences, not completed GPU draws.")
    print("Generated regions: " + " ".join(
        f"{key.removeprefix('generated_')}={value}" for key, value in totals.items()
        if key not in ("generated_regions", "generated_draws")))
    if (summary["batches_without_region_fields"] or summary["invalid_batches"]
            or summary["missing_fields"]):
        print("Generated regions: incomplete batch coverage; "
              f"legacy={summary['batches_without_region_fields']} "
              f"invalid={summary['invalid_batches']} missing={summary['missing_fields']}.")
