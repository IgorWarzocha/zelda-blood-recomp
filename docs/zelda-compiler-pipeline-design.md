# Carry compiler products to the GPU without rebuilding them

Implement this as part of the [runtime architecture pass](zelda-performance-direction.md). Split the reusable compiler graph from the resumable invocation graph. A shader that compiled earlier can still miss its deadline if live input preparation reconstructs everything between the artifact and the queue.

| Owner | Reusable product | Per-occurrence input |
| --- | --- | --- |
| Source and analysis | Decoded source, control flow, immutable resource-use projection and shader-stage effects | Captured values for the current invocation, never a stale resource or guest-byte proof |
| Native compilation and installation | Executable by source, capabilities and actual specialisation, including admitted bank policy | Exact live executable selection and consumer demand; prioritise the same pending product rather than starting another compile |
| Stage publication | Bank-use layout, rooted directory construction and stable mapping or selected-resource products under original owners | Changed root words, late selection, exact revoked or replaced mappings and producer receipts |
| Ordered issue | Native command and effects plan consuming those products directly | Original sequence, live resource/argument versions, fault position, readiness and completion leases |

## The current path still rebuilds live inputs

[Bank binding](../host/src/graphics/guest_shaders/resident/publication/banks.rs) compares private payload prefixes and rebuilds patched C0 data. [Window binding](../host/src/graphics/guest_shaders/resident/publication/windows.rs) can resolve ranges, rebuild disjoint spans and recapture mapping proofs. [Packet identity](../host/src/graphics/guest_shaders/resident/publication/identity.rs) compares whole component inputs and collects mapping witnesses. The [physical word owner](../nvn/src/publication/words.rs) still validates and compares incoming sequences. Physical reuse can therefore return an unchanged device buffer after expensive upstream work, not before it. The [warm comparison](../build/diagnostics/20261123-stage-publication/rust1100-warm-pair.md) recorded more worker samples in bank and window binding while the candidate displayed fewer frames. This identifies the boundary, not its exact wall-time cost.

Replace the reconstruction across those owners in one migration. Have the sealed stage procedure lend its original projections and publish changes at the input owner. Store only changed roots and ranges at their physical consumers. Reopen one component on a relevant mapping incarnation, vacancy, selection or value change. Preserve late GPU-produced selectors and exact fault positions. A stable BDA address or equal bytes supplies neither descriptor authority nor permission to overwrite an in-flight slot.

Use bounded ready CPU jobs for new analysis, compilation and live preparation. Split demand, compilation and installation so a cold consumer waits on the exact already-in-flight product. Use wakeable continuations at genuine dependencies, not inside synchronous shader compilation or inside a resource-owner lock. Preserve compiler identity, first failure, cancellation drainage and physical retirement independently. The [rustc query system](https://rustc-dev-guide.rust-lang.org/query.html) is a useful model for ownership and exact dependency reuse, not a proposal to import a general query engine.

## A smaller shader is a result, not the endpoint

The [bank specialisation](../build/diagnostics/20261123-stage-publication/admitted-bank-specialization.md) moved a reusable policy into executable identity. The [fragment receipt](../build/diagnostics/20261123-stage-publication/captured-fragment-register-pressure.md) established a real earlier binary and scratch regression. Reversing that growth matters, but does not establish executed spill savings or a material share of complete frame service. Take the compiler work across the affected classes: constant-bank loads, structured control flow and live ranges, quad operations and sampling. Keep unresolved and mutable cases on the complete guarded lowering. Preserve bank bounds, reached faults, alignment, alias-visible inputs and real producer ordering.

Validate the assembled path by joining real source and request, executable identity and installation, changing inputs, ordered submit and actual GPU execution. Measure removed analysis, proof reconstruction, publications and recordings per equivalent guest work separately from device service and displayed throughput. Use isolated shader or process captures when they decide a design question. They are not prerequisites for replacing a repeated handoff already demonstrated in source and receipts.
