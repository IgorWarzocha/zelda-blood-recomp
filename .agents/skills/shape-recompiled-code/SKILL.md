---
name: shape-recompiled-code
description: "Use for inflated generated IR, native fallback, repeated dispatch or state exchange, and redundant compiler products."
---

Cut guest/bridge execution overhead and compiled shader waste based on real `samples.txt` and `perf.data` measurements.

## Guest bridge & emission fast paths
- **Minimize per-call/per-leaf bridge overhead (`compiled-guest/bridge`):**
  - Throttle `clock_gettime(CLOCK_MONOTONIC)` inside high-frequency leaf/checkpoint probes using frame request counters rather than calling vDSO on every single basic block/leaf.
  - Use MXCSR-only `stmxcsr` / `ldmxcsr` (~3 cycles, skipping `ldmxcsr` when unchanged) instead of legacy x87 `fegetenv` / `fesetenv` (~60 cycles), while preserving `Frame` ABI layout (`#[repr(C)]` `Env` size/alignment).
  - For bridge-only iteration, rebuild `guest-bridge` (`libguest_bridge.a`) and relink a versioned `oot-rust-native-*.so` via `link.rsp` (keeping the baseline `.so` intact for A/B rollback) before investing in full guest object regeneration.

## Shader translation rules
- Keep shader changes coarse and semantic (fix the lowering class, not per-shader hacks).
- Preserve exact floating-point rounding, denormals, NaNs, saturation, barrier scopes, and fault ordering.
- Verify the loaded `.so` / shader cache identity in run logs so stale artifacts never masquerade as active changes.
