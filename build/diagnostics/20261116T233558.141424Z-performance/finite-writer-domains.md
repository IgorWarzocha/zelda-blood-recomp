# Finite write domains and the queued pointer fault

The focused run repeated the original Compute `73d781…369` fault at `+0x740`. Its selected GPU record proves UR4:UR5 = `0x1af9b6540` and R2:R3 = `0x1af9c8040`. The source loads R2:R3 from `[UR4:UR5 + 8]`, then reads at R2:R3 + 16. The failed target is therefore exactly `0x1af9c8050`. All five selected pointer-table words were unavailable before replay issued the dispatch, including the critical `+8` operand. The original abort remained `-6`, and output/completion publication stayed blocked.

The nested root was retained. Its receipt reports `pointer-unpublished-gpu-writer` during capture and `deferred-pointer-unavailable` at replay. That capture reason can include pending reservations; it is not an exact recorded producer identity. The ordinary prefix was admitted, but the pointed-to leaf was not.

## Proven permission overstatement

Authenticated analysis of this exact source has unresolved READ only. Every one of its 20 WRITE consumers has a complete, non-nested C0[0x70] or C0[0x80] root. With the actual dispatch [8, 1, 1], their displacement domains are finite and nonnegative: [0, 4294967295] or [8, 4294967303], with widths 4 or 8. Internal u32 wrapping is already represented by those conservative domains.

The captured WRITE bases are `0x27ef0d000` and `0x27eff6000`. Neither can reach the lower pointer table by any of those complete domains. Nevertheless, the old planner rejects the first WRITE extent as outside its declared allocation, turns WRITE into a global fallback bit, and assigns it to every bound object. Later WRITE roots then skip extent evaluation because that bit is already set.

For the captured eight ordinary bound alternatives, the source-derived permission consequence is:

| Binding | Bytes | Existing access | Access allowed by finite domains |
|---|---:|---|---|
| Uniform 0 | 16,960 | READ + WRITE | READ |
| Uniform 1 | 256 | READ + WRITE | READ |
| Uniform 2 | 512 | READ + WRITE | READ |
| Storage 0 | 192 | READ + WRITE | READ |
| Storage 1 | 112,000 | READ + WRITE | READ + WRITE |
| Storage 2, pointer table | 64 | READ + WRITE | READ |
| Storage 3 | 720,000 | READ + WRITE | READ + WRITE |
| Storage 4 | 80,000 | READ + WRITE | READ + WRITE |

Storage 1 remains writable because it is a reachable alternative from C0[0x70], even though it is not one of the two WRITE origins. This preserves cross-allocation alternatives already admitted by the old fallback.

## Implementation

`805bc8dd` retains checked possible address windows separately from genuinely unbounded access. A finite extent outside its declared object does not stop evaluation of the other roots in that access class. The union includes every such origin. Any opaque source access, missing pointer or scalar, undeclared candidate, unknown extent or arithmetic overflow retains the original broad fallback for that class.

Existing whole bound objects remain the candidates; their original mapping and unavailable-range witnesses are preserved. The change only omits an extra fallback permission when an entire candidate is disjoint from every proved possible window. Original root candidates and executed access/width guards remain. Texel-image preparation receives the same conservative unresolved access bits as before.

`0d67abc3` adds separate error-only metadata for an unavailable scalar: checkpoint CPU coverage, original and retained GPU-generation ranges/versions, current native/copy versions, pending epoch, and compact captured-input/invalidation/producer identities. It reads no guest payload and grants no new authority. These observations will distinguish a missing capture subscription from a later producer or copy-lineage rejection if the source still fails.

## Validation and remaining limits

The source analysis and bounds come from the authenticated real kernel and actual dispatch. Scoped rustfmt and diff checks passed; each touched handwritten source file stays below 500 lines. The parent owns the combined build and next actual game run.

The captured failure establishes missing queued pointer discovery and impossible table WRITE ownership. It does not identify the exact earlier producer whose input handoff failed. The finite-domain repair therefore needs runtime acceptance and may expose another genuine GPU-owned dependency. Neither this receipt nor the previous captures establish a loaded forest or whole-area readiness.
