- Production uses `native-guest` with trusted immutable NSOs and structurally checked execution manifests; `native-object` is a mixed-build diagnostic. Keep Cranelift out of default runtime dependencies.
- Use real `cpu::Cpu` offsets and direct guest addresses. No Kirikae masking or helper ABI.
- Preserve declared continuations, local labels, patch alternatives and spin gates. Unsupported instructions fail production emission, not guest traps or C fallback. Keep native arithmetic on SSA values; exceptional helpers take only typed operands and the original FPCR.
- Preserve unsigned guest pointers through PAC/AUT/XPAC. RETAA/RETAB → native trampoline. PACGA is separate.
- Preserve ordered memory ops even to the zero register. Private Cpu SSA proofs cannot hoist guest polling loads.
- Ordinary dispatch → publish dirty state. Callback return → reload used fields, including TLS. AAPCS does not preserve guest registers.
- Selective calls need the exact same-object core, closed transitive effects and `cg_native_leaf_admit`. Close the DAG over required production definitions before emission. Nested miss → publish each unpublished ancestor before dispatch. Published memory stays authoritative until its suspended caller resumes, including later host changes. Return → reacquire fields proved live in that continuation, or reload fully when its control has no liveness proof. Keep the suspension masks and value order tied to the exact Cpu ABI.
- Link-bound public entries carry immutable code identity, not execution authority. Known BLs may call their public native entry only after live admission and full required state publication. Changed thunk targets, declined admission and external tails use ordinary dispatch. Keep return-twice frames live across their tails.
- Original unambiguous unwind extents nominate procedures, independent of sampled addresses. Prove the original fragment graph before grouping. Keep every public entry, live seam admission and exact fallback for special control, aliases or unresolved ownership.
- Reuse declared same-object thunk proofs from checked discovery. Consume live admission, publish caller state before the faultable cell load, and dispatch the loaded value normally, even across modules. A declined admission dispatches the original thunk.
- On server, compare with `lifter/tools/compare_native_coverage.py` or `lifter/tools/compare_native_leaf_calls.py`. Match original image, spans, entries and generated layout. Share only `summary.json`. Judge executed entries, callback and state-transfer work from real captures. Static coverage and guest-thread CPU do not prove guest-instruction cost.

## Parallel object emission

Keep admission membership, checked source words, procedure groups and closed
call effects immutable through emission. Share one frozen declaration inventory.
Each worker owns its frontend and code-generation context. Only the object
owner publishes definitions and relocation/source receipts, in original order.
Earlier declaration must preserve the original per-entry linkage and colocation
promises. Worker scheduling must not change emitted code identity.

Share one CPU budget across module processes. Bound completed output separately
from CPU work, and retain its storage credit until ordered publication. Every
assigned predecessor must already own that credit. Failures withhold the product
and cancel only owned work. Diagnostic capture data keeps one definition owner.
