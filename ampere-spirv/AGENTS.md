- `DecodedSource` owns immutable analysis and proved CFG → analysis, barriers and emission. Reuse without reparsing or reproving. Structure only with entry, exit and effect proofs. Failed proof → dispatch at every legal PC, including straight-region interiors.

### Operand proofs

- Share reached scalar prefixes as immutable node, word, variable and source-ID blocks. Continuation owns only its suffix, retains prefix lifetime and charge. Preserve first-visit dense IDs, dependency order and unseen-expression fallback. Keep numeric facts and budgets private. Weak nomination lends only an already-owned continuation. Charge source indexes once. Count prefixes held by descendants/evaluators against source and global bounds.
- Source provenance and scalar plans retain candidates and dependency structure. Each queued op supplies CB words, geometry and admitted owners → establish current offsets and residency there. Replay required CB32 dependencies on evaluator reuse. Unknown offsets never authorise nested pointer reads.
- `interface.rs` owns V/TC/TE/G/F/C/T/M root ABI, not NVN order. Slots follow `Analysis::global_hint_keys()`. Qualify full dynamic address, width and permission at every reached hint access. Miss → directory. Source/evaluator structure proves no dynamic access.
- Original per-site hint rows own preferred global intervals with stateless misses. Invocation-local adaptive lookup only on unhinted ops. Do not thread mutable admission cache through hinted ops to work around hidden driver inlining. Count whole-vector and scalar fallback shapes separately. Exclusive arms are not duplicate executed reads.
- Cache immutable metadata only, never guest bytes. Keep missing-resource faults at executed accesses, including scalar order and partial results. Only present, nonempty graphics C3..C16 and Geometry C17 permit aligned out-of-range zero.
- Guarded constant-bank arms qualify immutable extents and physical base alignment once → aligned literal loads and exact indexed sites certified by the source table. Read guest words at their original PCs. Failed guard → complete original arm. Clear the certificate before cold arms and deferred helpers.
- Read-only loads need current physical-bank ownership. Original stage may retain proof in `Specialization.readonly_constant_banks` before executable selection. Qualify both executable keys and complete request codec. Default and explicitly decoded legacy masks are zero. Literal bank → choose form at emission. Dynamic bank → original bank guard, then mask. Preserve reached bounds, alignment, faults, vector/scalar fallback and alias-visible loads.
- Outlined constant helpers keep separate read-only/mutable identities. Pass descriptor/fault args, never entry-function SSA. No unused runtime bank flags or cached guest values. Earlier ordered private compute-argument copies do not invalidate the consuming module promise. Other graphics/mesh patch targets stay conservative.

### Images and lanes

- Share image eligibility via `ImageUse::accepts_binding`. Implicit TEX requires derivative-group control, immutable uniform handle and lookup, and unmodified hardware coordinates. Otherwise keep gradients outside descriptor selection. Runtime arrays need the header-directory route and live bounds.
- Resident sampled-image directory owns disjoint versioned prefix + per-binding pointer/count headers. Retain immutable rows and headers through physical completion. Preserve binding, live count, pointer and ordinal bounds, legacy flat maps and reached faults. Both readers reuse root admission. Physical version is separate from unchanged serialized request/artifact ABI. Rotate normal compiler identity without stranding typed requests.
- Runtime sampler lookup returns row ordinal + policy → cache together under one invocation-local handle key. All reached consumers reuse result. Preserve root/header/binding/live-count checks, missing sentinels and original faults. Retain immutable metadata only, never guest handles or sampled texels.
- Guest warp = 32 lanes on wave64. A proved in-segment XOR uses the ordinary shuffle execution scope. QuadSwap can add fragment helpers. Predicated R2UR elects an enabled lane and writes all participating lanes.
- Cooperative HMMA preserves each K8 half-round and scratch reuse order. Materialise live fragments before raw reads and selected fault capture.

### Control recovery

- Local PC recovery needs proved single entry/exit. Keep legal entries and faultable reads at original dynamic PCs. Unknown memory ordering, unproved tokens or participation-sensitive effects → dispatch.
- Reuse proved call/return ownership. Known callee return ends a procedure, not caller control recovery. Unresolved indirect entries keep full dispatch.
- Closed forward private token region → one original copy per block + explicit incoming edge predicates. Read predicates and faultable operands only on reached paths. Rejoin matching token. Check completed shared barriers. Stores, atomics, collectives, abandonment, external entries and unknown effects require proof or visible fallback. Never duplicate tails to fit syntax.
- Forward scopes keep one original body and exact BSYNC exit. Distinct live slots and exits for nested tokens. Reject external entries, crossing owners, abandonment and completed shared-barrier sites. Copied scalar tails need private register effects and bounded growth.
- Loop exit epilogue stays on sole original edge before matching BSYNC. Keep unconditional backedge and all shared-memory iteration ops. Require straight lane-independent epilogue and completed barrier proof.
- Private cyclic or nested compute token body may keep original PC cases in a closed local island, even without a following collective. Preserve exact BSSY entry and outer BSYNC exit, nested ownership and abandonment rules, fault PCs and all legal entries. Reject lane-ordering effects or any completed shared-barrier site inside. Less whole-function dispatch does not prove remaining indirect work cheap.
- Prefer proved native region plan before local PC loops. Unrelated whole-function dispatch does not invalidate closed local intervals. Only intersecting completed barriers revoke intervals. Discarding an enclosing plan does not discard independent local proofs. Forward scopes require complete native plan.
- Unique terminal block may stay on its sole branch. Keep every executed op, fault PC and return. Reject live tokens, interior entries, participation-sensitive effects and completed shared barriers. No copies of shared terminal bodies.
- Changed loop continuation needs source-effect and completed barrier proofs. Shared accesses outside can inject convergent barriers inside. Check full interval, nested bodies and final latch.
- Fragment source-table recovery keeps original C1 load and all fault continuations. Bounded unsigned index → structured forward switch only behind draw-uniform immutable C1 presence/extent guard. Missing or short → complete original dispatcher. Never assume non-faulting.
- Switch cases need disjoint closed intervals and exact BSSY/BSYNC exit owner. Tail-only token exits may merge in their selections if they skip no remaining work or branch barriers. Keep the enclosing loop for non-tail breaks. Never copy, hoist or add participants to helper-sensitive work.

### Evidence

- `fault_report.rs`: elect at caller → capture full registers → publish marker last. Exclude fragment helpers. Never add SampleId for diagnostics.
- Private `build/` captures: `ampere-spirv native CONTROL CODE OUT.spv` and `spirv-val --target-env vulkan1.4`. Assert `--cooperative-matrix` and `--preserved-float16` independently. CLI success does not validate live typed resources.
- Captured source analysis: `python3 ampere-spirv/benchmark-offsets.py COMPILER CONTROL CODE OUT.json --dispatch X Y Z`. Not queued admission.
- Trace actual entry guard and both successors before attributing dispatcher work. ControlFlow metadata and large PC switches can be cold fallback. Layout and static counts do not establish executed GPU cost.
