# Run31: PR203 actual late whole-overview activation

The runner's explicit option configures and announces the existing manual marker without starting the overview at first present.
Build31 passed and the combined runtime exercised the exact source files in this PR.
The source blobs in validation.json match both source commit 09d765eb5d556460360a9e0508fc2d519dda1522
and run revision 3b4c6e53688bd95c07dbf882cdefd773c8fd84b7. This commit changes evidence only.

## Actual observed result

- Run: 20261117T103119.238444Z-performance.
- Host SHA256: 362129afb116d78a8548c4ddec659d32a1cb4d2866b4e28958a6d714b5a74cd2.
- Compiler: f5845364c17275cb4d379e8459870fed2b6d0168c2c9436450d24357c4550a24.
- First guest present: 52.243437537 seconds after runner start.
- Root marker interval: 173884660437513..173884660477013 CLOCK_MONOTONIC ns.
- Activation event: 173888198475863 ns; completed guest present: 173888198436692 ns.
- Boundary guest ordinal: 15171, host-frame metadata: 14185.
- Start follows the marker by 3.537959679 seconds.
- Header: whole_run=true, whole_on_trigger=true, 60-second collection cap, two-million-record cap.
- Footer: 11 subsequent guest-present completions, dropped=0, missing_gpu_results=0, collection_cap_reached=true.

This demonstrates activation well after first present, at the next observed
fault-checked guest-present boundary following the marker. It does not relabel
these guest completions as separately verified displayed forest frames.

The closed trace is 18,656,078 bytes / 158,336 lines, SHA256
ae5fcf84bca82f66b9847a6563fe3ab9555a7921a549a071ffab24561dff5e31.
The owner independently streamed and hashed the entire closed file once, and
matched its first, capture_start and final rows to root-whole-identity.json.
Only those three rows and bounded identity/configuration metadata are published.

## Configuration and stop

The manifest records WHOLE_SECONDS=60 and WHOLE_ON_TRIGGER=1 with the fresh
run-local causal path and marker. Frame capture and GPU metadata audit are null;
replay phase profiling is disabled. Existing operation causal profiling remains
enabled and reached its separate 4,096-operation cap. That omission remains
explicit and is not covered by the trace footer's zero-drop result.

Root requested SIGTERM at 174021711157569 ns after the trace closed;
the host was gone at 174025915528900 ns. The runner independently
reports ended / exit 0. Its intentional_interrupt=false field is preserved
separately from the root stop record.

The root selected an actual washed-out forest scene. Successful collection does
not accept rendering, gameplay, frame rate or ordinary performance. CPU wall
spans include waits; GPU envelopes include dependencies. The trace retains
missing_edges=preexisting_jobs_before_capture. No missing edge is reconstructed.

## Scope

The existing default whole start, event filters, record cap and draining
semantics remain source-reviewed and unchanged. Only the new positive manual
configuration is exercised here; no synthetic negative tests or extra game run
were launched by this owner.

Files: validation.json, the unmodified bounded root identity/stop/result files,
and trace-boundary.tsv. The full private trace remains with the exact run.
