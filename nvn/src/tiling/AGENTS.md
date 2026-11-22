- Batch consecutive full raw-to-image copies only when the original raw inputs
  are read-only and each native destination is independently owned. Keep exact
  image and raw hazards, copy alignment, and disjoint word-aligned scratch.
  Stop at observers, masked seeds, reverse writes, or encoded/decode targets.
- Use ordinary physical body stamps to measure grouped detiles. Per-operation
  endpoint probes split the run and must not stand in for its device execution.
