---
name: shape-recompiled-code
description: "Use for inflated generated IR, native fallback, repeated dispatch or state exchange, and redundant compiler products."
---

Follow real workload inputs through analysis, emission, optimisation and execution to locate lost semantic facts. Then fix the general lowering and all related fallback/re-expansion sites in a coherent compiler pass. Preserve exact local proofs even when another region still needs dispatch; keep ordering, faults and participation boundaries explicit. Use the retained real source corpus to validate the assembled pass, and combine compatible runtime ABI changes before the full game gate. Do not require per-edit benchmarks. Count structures causing expansion, not just total instructions; keep unmeasured per-shader cost uncertain.

For GPU time, start with the expensive executed dispatch in the run's `shader-dispatches-private.json`. For translation coverage, scan retained native sources with `tools/scan_suspicious_shaders.py`; after changing a lowering, inspect other captured users of that instruction, not just the motivating shader. Match the variant and compiler ID to preparation receipts. Static expansion is not GPU time. Match execution scope to guest BAR and HMMA sites and trace the scratch edge before removing a barrier.

Inspect backend expansion as well as source IR. Match driver statistics and
native assembly to the original emitted source and specialization, including
actual wave size, register allocation, scalar spills and scratch use. An outlined
helper or DontInline hint does not guarantee a native call boundary. Shared
mutable lookup-cache state can keep values live across many inlined accesses,
including cold fallbacks behind exact immutable resource hints. Check whether
those hinted misses can use a complete stateless search while unhinted accesses
retain their own adaptive path. Keep each dynamic address, width, permission,
alignment and fault check at its original access.

Check memory-order amplification against the exact guest ordering class and
shader stage. Per-access visibility and whole-memory fences are different
products. Before changing either, establish the module's actual memory model,
enabled device capability and legal source/target scope. A compute-only lowering
does not establish graphics legality, and broad graphics fences need their real
constraint rather than an inherited conservative policy.

Remove work before expansion. Construct reporting outputs after fixed-point convergence, not on discarded transient visits. Express exact Boolean and word operations directly. Intern literals by type, width and raw bits. Unused results do not make faultable operand reads unobservable. Preserve floating-point rounding, denormals, signed zero, NaNs and instruction-specific saturation.

Recover general control-flow classes instead of recognising shader hashes. Preserve every legal entry, dominance, joins and exits. End shared regions at predicate changes, faults, ordering and participation boundaries. Uniformity and subgroup size need proof in the exact execution scope, not a device-wide assumption. Join looped ballots, reservations and stores by dynamic iteration as well as subgroup; each lane's last hit can belong to a different vote.

For an indirect branch, trace the guest register back to its producer. Distinguish a missing target-set proof in the lifter from a valid target missing its runtime entry. Check the original image, relocation and loaded code identity before changing either. An observed destination proves a reachable target, not the complete set. Fix the owning analysis or registration, regenerate, and keep unresolved destinations on exact dispatch.

Derive reaching dirty state and callee effects at compile time, including predecessors and backedges. Selective state exchange needs a proven callee and an admission path that cannot observe unpublished state. Otherwise publish and reload fully. Direct calls and fused transitions must retain stop, deadline, override, fault and scheduling semantics.

Use a cheap exact certificate before exhaustive evaluation only when it covers the complete domain. Bounds witnessed at actual endpoints can establish extrema. Sampled endpoints cannot establish totality or hide unsupported interiors. Failed certificates keep the original exact route.

When repeated specializations differ only in live resource occupancy, check whether the native API and compiled representation can express runtime bounds. Share executable shape only where capabilities and compiler semantics prove it; validate current occupancy, bindings and faults on every use, and retain the exact-count fallback.

Separate immutable compilation identity from live execution authority. Trace omitted key fields through emission, reflection, faults and runtime use before declaring equivalence. Keep original requests where runtime interpretation needs them.

Inspect work before a warm cache hit. Retain decoded sources and compiler products through live consumers instead of repeatedly encoding or copying them. Defer expensive preparation until a real consumer needs it. Keep final validation when collapsing process or transport boundaries.

Verify activation as well as generation. A host rebuild may leave an old guest library or shader product loaded. Smaller IR and static native coverage do not establish dynamic speed. For dispatch timing, match source, typed variant and actual workgroup counts. An indirect packet position identifies the executing product but does not prove equal work unless the GPU-produced counts were captured. Then check the normal workload.

For a lowering fix, inspect the named operation in the exact consumed module and find a real operand that distinguishes it from the wrong form. For multiword loads, check whether a destination overlaps the guest address register: compute the address from the incoming register once, not again after writing the first result. Preserve the order of faultable accesses. SPIR-V validation cannot detect this clobber.

