# Shared shader access helpers

## Helper boundaries

`ampere-spirv/src/emit/native/global_access.rs` owns one scalar global helper per width, signed-load, load/store and CTA-scope shape. Each original scalar component still resolves its own guest address and permissions at its original position. The helper receives the resolved physical address, original guest address, fault address, original site and incoming register bits. It owns the existing zero/alignment check, memory operation and fault-report call.

`root_hints.rs` folds the already-loaded hint comparisons into pure selections. Reverse priority preserves the first matching hint. A separate boolean records a match because a matching physical-zero sentinel must suppress directory fallback and fault at the access. No guest memory operation is speculated by these comparisons or address additions.

For sources whose existing policy already chooses a shared hinted lookup, `outlined_spans.rs` receives that match flag and selected physical address. It returns the selected address on a hit and performs the original full directory search on a miss. Directory pointer and count arguments come from immutable invocation-entry snapshots, so calling the helper on a hit adds no directory-entry reads. Small sources retain their existing inline directory policy. Unhinted adaptive lookup policy remains in its original owner.

The helpers request `DontInline`. SPIR-V defines this as a performance hint. The driver may still inline the helpers. See the [SPIR-V function-control definition](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html#Function_Control).

## Preserved access and fault contracts

| Contract | Retained mechanism |
| --- | --- |
| Original source and modifiers | Decoding, original code, address computation and mode admission stay in their existing owners. |
| Load address overlapping a destination | The original base address is computed before any vector or scalar destination write. |
| Split vector access | Full-width vector admission stays in place. Its fallback resolves and executes components in original order. |
| Failed load destination | The helper returns the complete incoming 32-bit value on failure. It does not sign-extend that value. Earlier successful components remain written. |
| Signed byte and halfword load | Sign extension occurs only in the successful read arm. |
| Failed store | The helper reports the original fault without writing guest memory. |
| Memory scope and ordering | The helper calls the existing load/store emitters with the same width and CTA scope. Surrounding fences remain at the original instruction. |
| First fault | The existing reporter receives the original site, guest address, width and access. Its election and record ownership do not change. |
| Diagnostic register snapshot | When full fault capture is enabled, scalar accesses retain their original inline body and caller-owned register snapshot. |
| Hint priority and zero sentinel | The first match wins even if its physical address is zero. A matching zero never falls through to a later hint or the directory. |
| Helper SSA dominance | Only parameters, helper-local variables and module constants/types enter helper bodies. Root snapshot SSA stays in the caller. |
