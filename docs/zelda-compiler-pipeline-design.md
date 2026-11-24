# Compiler products and live GPU inputs

Split the reusable compiler graph from the resumable invocation graph. Carry the products through the original owners to ordered issue.

| Owner | Reusable product | Per-occurrence input |
| --- | --- | --- |
| Source and analysis | Decoded source, control flow, immutable resource-use projection and shader-stage effects | Captured values for the current invocation, never a stale resource or guest-byte proof |
| Native compilation and installation | Executable by source, capabilities and actual specialisation, including admitted bank policy | Exact live executable selection and consumer demand; prioritise the same pending product rather than starting another compile |
| Stage publication | Bank-use layout, rooted directory construction and stable mapping or selected-resource products under original owners | Changed root words, late selection, exact revoked or replaced mappings and producer receipts |
| Ordered issue | Native command and effects plan consuming those products directly | Original sequence, live resource/argument versions, fault position, readiness and completion leases |

## Reuse and readiness

Publish changes where inputs originate. Reopen a component only when the relevant mapping, vacancy, selection, layout or value changes. An unchanged physical buffer does not justify rebuilding the input directory upstream. A stable BDA or equal bytes grants neither descriptor authority nor permission to overwrite a live slot. See [retained input projections](retained-input-projections.md) for current mapping and geometry contracts.

Join simultaneous demand for the same executable. Keep CPU work on bounded workers and wake the original consumer when its exact product is ready. Keep ordered capture verdicts and physical retirement independent of compiler readiness. See [live pipeline ownership](startup-pipeline-demand.md) for demand, driver admission and cold preparation.

Specialise stable facts at compilation. Recover hardware bank, quad and sampling operations where their original bounds, participation and resource semantics permit. Shorten control-flow live ranges without moving reached faults or mutable reads. Compare installed executables and actual device work separately from compiler cost.
