# Native shader operations on RDNA 4

Start with the actual installed executable and its original guest Source. A supported opcode, a smaller intermediate module or a faster offline compile does not prove a device improvement. Join reached events to the installed stages and compare ISA, wave size, allocated registers, spills and event service for equivalent work.

## Quad exchange

A guest `SHFL.BFLY` with control `0x1c03` and XOR 1 or 2 selects within a four-lane segment. It can use a native quad operation where execution, participation and result semantics agree. Preserve predicate outputs, active-lane guarantees and fallback for unresolved controls. Check [the warp emitter](../ampere-spirv/src/emit/native/warp.rs) and ACO's quad/permutation selection before changing wave size. ACO may already recover a constant exchange.

Use subgroup 32 or a proved equivalent where guest warp partitioning matters. Keep vote, ballot, reduction and shuffle semantics for both halves of a wider wave, including inactive sources.

## Sampling

Keep original texture and sampler ordinals, numeric component type, view class and the actual enabled device capabilities. The [sampler qualification contract](retained-sampler-qualification.md) describes where those proofs come from.

Implicit derivatives are legal only where participation and the control flow around descriptor selection permit them. A single material group does not prove a uniform successful lookup. Keep explicit gradients computed before a divergent arm where that is the required derivative-safe route. Preserve bias, LOD, compare mode and offset-before-wrap semantics. Use [Maintenance8](https://docs.vulkan.org/features/latest/features/proposals/VK_KHR_maintenance8.html) for eligible dynamic offsets. Consider `ConstOffsets` for gathers only with exact compile-time tap ordering and legal offsets.

## Vertex fetch and fragment exports

Keep typed native vertex fetch and real instance divisors. On RADV, a dynamic fetch declaration can select a shader prolog. Try baked fetch only for stable, common declarations where the actual prolog or driver requalification is material. Replacing formatted loads with generic buffer addressing can move work into the shader.

Retain native colour, depth and sample-mask exports with the original interpolation and write semantics. Measure the actual export epilog, format and channels before trading dynamic state for baked formats. Do not replace fixed-function attachment operations with storage-image effects merely to simplify code generation.

## Task and mesh outputs

Identify the API stage even when RADV labels Task or Mesh execution as hardware compute. [Mesh staging](../ampere-spirv/src/emit/native/mesh/stage.rs) preserves original counts, lane-visible payload and attribute addressing. Write directly to native outputs only for proved write-only fields with exact byte-to-output mapping, producer lane, bounds and a legal dominating output-count operation. Cross-lane observations, ambiguous offsets and reachable original readback retain staging.

Compare actually executed instructions, LDS traffic, barriers, emitted groups and primitives. If the driver recreates equivalent staging, no work was removed.
