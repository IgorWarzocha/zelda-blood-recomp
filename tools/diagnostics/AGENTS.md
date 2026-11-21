- A collector's filename is its delivery scope. Export `collect(out: Path, phase: str)`. Keep domain logic here, not in runner or delivery branches.
- Use the exact run's existing artefacts and bounded `_shared` readers. Collectors must not launch probes, wait, contact services or control the process. Remove incident-only parsers when their defect is resolved.
- Preserve byte offsets, line numbers and complete log hashes across raw chunk boundaries. Join GPU samples by installed executable identity, not preparation order. Fault headers must describe executed faults, not candidate admissions.


- Execution-plan coverage uses the original completed guest-display timestamps
  and an explicitly named consecutive displayed interval. Logical draw admissions
  include empty or predicated operations and do not prove GPU execution. Keep
  non-draw launch and real call-boundary fallbacks separate. Cumulative stage/native
  samples cover their own first/last endpoints; report their phase lag and gauges
  instead of treating them as exact full-frame counts.
