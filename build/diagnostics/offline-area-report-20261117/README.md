# Offline area-loading report: observed preparation joins

This extends the existing report. It does not compile, run a game, attach a
profiler, create a capture, alter a cache or publish a readiness verdict.

`tools/area_loading_report.py RUN --profile PROFILE --recipe RECIPE_HEX --json`
selects exact observed recipe links. `--source SOURCE_HEX` selects checked
request/source coverage and related recipes, while source-matched CPU jobs remain
explicit context. Both selectors are repeatable 8-64 character lowercase hex
prefixes. The profile must resolve to the run's recorded profile.

The report distinguishes request/recipe envelopes, CPU compile events, native
queue/return events, explicit owner READY and a completed aggregate owner pass.
It does not normalize typed requests, infer execution, or convert source equality
or candidate generation into per-key readiness. Selected jobs without an exact
recipe link are counted as excluded and remain unknown for those selectors.

## Actual validation

`actual-runs.json` records two invocations on stopped, existing Run25 and
Run24b logs, their exact commands, tool identities, complete initial-prefix
hashes, selected source/recipe/native-job evidence and distinct process/visual
outcomes. The script only consumed already existing metadata.

Run25's selected recipe joins pipeline 122 to 26,625 words, a credit wait and a
successful return. Its 16,632 ms job elapsed time includes admission. The completed
903-install owner pass is separate; no individual READY log is invented. Two
same-source fragment compile jobs are retained as contextual alternatives, not
assigned to one raw request by proximity. Process-error/-6 and the explicit
washed-out root scene judgment remain separate.

Run24b's source selector finds four observed recipes, with exact native queue and
return rows for two. The other two remain unjoined. No CPU compile events were
recorded in that warm run, so no per-request CPU completion is fabricated.
The runner's visual-failure result remains intact, while absent root-stop
metadata stays absent.

Both fixed initial prefixes were complete and unchanged during reading.
The evidence includes output hashes and paths for the full selected private
reports. Those reports contain metadata only and are not duplicated in this
commit. No raw shader, image, guest memory or cache payload is published.

The report's execution time describes only these offline metadata reads. It is
not a game performance result or a recommendation about runtime concurrency.
