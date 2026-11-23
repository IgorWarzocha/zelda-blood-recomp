- A collector's filename is its delivery scope. Export `collect(out: Path, phase: str)`. Keep domain logic here, not in runner or delivery branches.
- Use the exact run's existing artefacts and bounded `_shared` readers. Collectors must not launch probes, wait, contact services or control the process. Remove incident-only parsers when their defect is resolved.
- Preserve byte offsets, line numbers and complete log hashes across raw chunk boundaries. Join GPU samples by installed executable identity, not preparation order. Fault headers describe executed faults. Keep logical admissions, physical command envelopes, shader execution, completed guest display and visual acceptance as distinct observations.

- Execution-plan coverage uses the original completed guest-display timestamps
  and an explicitly named consecutive displayed interval. Logical draw admissions
  include empty or predicated operations and do not prove GPU execution. Keep
  typed sample operations, stateful launch fallbacks and real call boundaries
  separate; older captures without the sample field cannot establish that split.
  Cumulative stage/native
  samples cover their own first/last endpoints; join shared request ordinals
  where available and report phase lag and gauges. Missing instrumentation is
  unavailable evidence, not zero work. Separate direct generated guest entry
  samples from ABI, SDK and scheduler work; neither cross-thread CPU sums nor
  wall minus user-mode CPU establish a serial latency or measured wait.

- Generated-region new-draw counters describe first linked Program encodings.
  Native-recorded and native-reused counters describe the draw-body primaries
  inside them. Keep physical Program owners distinct from the flattened primary
  command buffers, including fresh admission/output segments. Extra primary
  commands in one submit are not extra queue submissions. Name the retained
  region coverage before using a cache hit rate to describe overall work.
