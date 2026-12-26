---
name: retain-runtime-proofs
description: "Use when hot paths repeat validation, scan unchanged metadata, copy immutable data or move unexpectedly large values."
---

Trust inputs their owner guarantees are immutable (including dumped game images, sealed RomFS entries, and cached shader metadata) — never rehash or revalidate them downstream.

## Keep proofs cheap and flat
- Prefer **flat vectors, direct-indexed arrays, bitmasks, or a single atomic epoch/generation** over pointer-chasing trees, deep wrapper graphs, or dual shadow indexes.
- Invalidate at the actual mutation boundary using exact owner identity + byte range; remember same-value/ABA writes can still invalidate, whereas read-only accesses do not.
- Separate immutable structure (shader bytecode, descriptor layout, vertex/pipeline shape) from mutable per-draw operands and completion lifetimes. Retain immutable products directly on their owning object or fixed slot instead of rebuilding lookup keys on every draw.
- Keep hot struct footprints compact: avoid embedding cold diagnostic counters or oversized scratch structs directly inside hot `Host`, `Queue`, or draw-state records (cache-line bloat shows up directly in steady-state FPS).
- When dirty-checking CPU-writable surfaces (such as pitch-linear R8 dynamic font atlases), gate the check once per frame and use an unrolled word hash rather than hashing per draw or per-byte loops.
- Account for physical vs logical retirement: logical eviction does not free GPU memory or staging slices while a command buffer is still in flight.
- **Guard state mutations with exact equality first:** mutating an unchanged graphics or binding field needlessly dirties downstream descriptor/pipeline state. Compare float state bitwise when `-0.0` or NaN payloads matter.
- **Keep per-batch retention O(1):** use small direct-mapped filters, bitsets, or flat generation stamps instead of linear scans over per-batch resource lists, and keep hot lookup tables inline rather than heap-allocated per draw.
