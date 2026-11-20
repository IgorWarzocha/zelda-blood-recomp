---
name: shape-recompiled-code
description: "Use for inflated generated IR, native fallback, repeated dispatch or state exchange, and redundant compiler products."
---

Follow an actual workload input through analysis, emission, optimisation and execution. Find the first stage that loses a useful semantic fact. Count the structures causing expansion, not just total instructions.

For shaders, run `tools/scan_suspicious_shaders.py` on retained native sources before inspecting individual programs. Use prep receipts and their compiler ID for emitted-code findings, or the run's `shader-dispatches-private.json` for measured candidates. Separate static expansion and barriers from GPU time. Match execution scope to guest BAR and HMMA sites before calling a control barrier redundant; trace the scratch edge in the emitted module. Never substitute a different variant for a missing artifact.

Remove work before expansion. Construct reporting outputs after fixed-point convergence, not on discarded transient visits. Express exact Boolean and word operations directly. Intern literals by type, width and raw bits. Unused results do not make faultable operand reads unobservable. Preserve floating-point rounding, denormals, signed zero, NaNs and instruction-specific saturation.

Recover general control-flow classes instead of recognising shader hashes. Preserve every legal entry, dominance, joins and exits. End shared regions at predicate changes, faults, ordering and participation boundaries. Uniformity and subgroup size need proof in the exact execution scope, not a device-wide assumption. Join looped ballots, reservations and stores by dynamic iteration as well as subgroup; each lane's last hit can belong to a different vote.

Inspect why a whole region falls back. Implementing one common unsupported instruction class can recover more native execution than polishing dispatch.

Derive reaching dirty state and callee effects at compile time, including predecessors and backedges. Selective state exchange needs a proven callee and an admission path that cannot observe unpublished state. Otherwise publish and reload fully. Direct calls and fused transitions must retain stop, deadline, override, fault and scheduling semantics.

Use a cheap exact certificate before exhaustive evaluation only when it covers the complete domain. Bounds witnessed at actual endpoints can establish extrema. Sampled endpoints cannot establish totality or hide unsupported interiors. Failed certificates keep the original exact route.

When repeated specializations differ only in live resource occupancy, check whether the native API and compiled representation can express runtime bounds. Share executable shape only where capabilities and compiler semantics prove it; validate current occupancy, bindings and faults on every use, and retain the exact-count fallback.

Separate immutable compilation identity from live execution authority. Trace omitted key fields through emission, reflection, faults and runtime use before declaring equivalence. Keep original requests where runtime interpretation needs them.

Inspect work before a warm cache hit. Retain decoded sources and compiler products through live consumers instead of repeatedly encoding or copying them. Defer expensive preparation until a real consumer needs it. Keep final validation when collapsing process or transport boundaries.

Verify activation as well as generation. A host rebuild may leave an old guest library or shader product loaded. Smaller IR and static native coverage do not establish dynamic speed. Compare the affected stage on the same real input, then check the normal workload.

For a lowering fix, inspect the named operation in the exact consumed module and join a real operand that distinguishes it from the wrong form. A valid SPIR-V module can still encode the wrong signedness or scan direction.

