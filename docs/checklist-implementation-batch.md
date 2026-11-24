# Zelda checklist implementation batch

This batch starts from `293bb59284211f4364a00cbe629b9c1e71d98489` and accounts
for all 51 Echora and 18 Fritchii checklist entries. It contains fourteen focused implementation PRs with coherent source
changes, preserves mechanisms already present in that baseline, and identifies
the exact original-workload evidence still needed. A compiler check does not
close a gameplay, visual, timing or pressure qualification row.

The assembled branch is `integration/zelda-checklists-20261124`. Its integration
commit retains the published implementation heads as parents. The individual
PRs remain useful ownership and rollback boundaries. Main is unchanged.

## Implemented changes

| PR | Owning change | Work removed or corrected |
| --- | --- | --- |
| [343](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/343) | Native call state | Reload only live callee-written CPU fields, pack suspended values with field masks, and publish escaped ancestors once. |
| [344](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/344) | Vertex declarations | Retain admitted declarations and per-binding fetch bounds, share format widths, admit supported nonunit divisors, and preserve zero-count fetch semantics. |
| [345](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/345) | Raw observations and conditions | Extend early observations beyond aligned reports to actual raw producers and final readers, honour cuts through retained tapes, and retain conditional shape without an arbitrary operation-count cutoff. |
| [346](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/346) | Shader discovery and compilation | Enqueue cold exact previews on the existing compiler cohort. Required demand promotes the same flight. Optional work is bounded and leaves a lane for live demand. |
| [347](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/347) | Physical shader input ownership | Carry original input groups across publication, stage assembly and descriptor materials. Retain distinct mappings, upload receipts and canonical effects instead of rebuilding every row at each launch. |
| [348](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/348) | Global address analysis | Preserve full-width constant-scaled unsigned address products and constant-bank pointers. Reuse geometry across unrelated bank changes. |
| [349](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/349) | Present admission | Replace the single outstanding-present gate with the existing four-present capacity, align transport capacity, and retain exact source-copy and failure ownership. |
| [350](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/350) | Mapping projections | Lend original affine runs and positive sparse pieces. Qualify only the selected span instead of walking all retained mapping owners first. This PR is stacked on 347. |
| [351](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/351) | Recorder capacity | Remove the exact queued wrapper and return its credit when ordered issue claims its unstarted job. Entered work retains its original result and accounting. |
| [352](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/352) | Recorder and device ownership | Remove device loans from pure settings, narrow immutable binding loans, and release GuestDevice across exact recorder or registry waits through one shared admission helper. |
| [353](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/353) | Sampled selector writers | Retain exact image-writer indexes at original point/body owners and canonicalise current raw writers once per operation. Each selector queries the index instead of rescanning the catalogue. |
| [355](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/355) | Sampler and view admission | Retain successful catalogue/material capability proofs, qualify source depth comparison against actual format support, and share ASTC physical-format selection with allocation. |
| [356](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/356) | GPU input analysis | Carry the exact StageTemplate analysis into packet inputs. Compare immutable source/artifact interfaces and classify scene requirements once per retained facts owner. |
| [357](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/357) | Imported directory admission | Decline exhausted or unavailable optional imports before Vulkan buffer creation, and join actual imported objects to exact enqueue diagnostics. |

## Shared ownership and helpers

The GPU-input changes replace repeated work across owners. `PhysicalInputs`
is shared by resident publication, graphics assembly and native descriptor
materials. Its original groups retain geometry and canonical effects.
`admit_mapping` and `admit_upload` give the direct and retained paths the same
authority boundary. `BindingSpan` handles both the compact single-row case and
an original affine run without discarding any of its mapping owners.

The other passes consolidate the same kinds of duplication at their actual
owners: one vertex format-width helper, one physical ASTC format selector, one
full-width displacement evaluator, one compiler-flight queue, one recorder
admission helper, and shared exact selector-writer indexes. They do not create
a second global resource registry or use metadata equality as byte authority.

Current mapping incarnations, descriptor selection, ordered CPU observations,
GPU writers, exact fault verdicts and physical completion remain independent
where their underlying facts can actually change.

## Echora entries requiring current qualification

"Implemented" below describes source progress within the row's original
scope. The remaining column preserves the rest of that scope.

| Checklist entry | Source outcome | Remaining qualification or concrete blocker |
| --- | --- | --- |
| Ongoing: hot native execution. | 343 removes redundant native state exchange and repeated ancestor publication. Existing original call admission and continuation ownership remain. | Regenerated original guest objects, reached side exits, preemption and completed work. |
| Hot text layout. | Existing paired ordered/unordered products, ELF identity and huge-page admission are retained. See [native text layout](rust-native-text-layout.md). | Equivalent original scenes, instruction-fetch counters, actual backing and startup costs. No new layout policy is justified by this cloud build alone. |
| Sampler and geometry limits. | 344 and 355 extend actual vertex, divisor, depth-format and sampler-view admission. | Reached borders, packed formats, stencil, reduction, task stages and direct/indirect instance operands. Genuine unsupported device combinations remain explicit. |
| Transient aliases. | Existing ordered CPU generations, original image incarnations and operation-cut raw/image ownership are retained. | Join the actual transient writer, image/view incarnation and first executed sample in the failing scene. |
| Compressed alias production. | Existing BC integer block views, compressed-parent regions, exact alias bridges and separate ASTC encoded planes remain. | Follow an executed integer-view write through its exact region and visibility to the compressed sample, including its predicate. |
| Reconstruction quality. | Existing original-camera input, defining-draw depth and depth-qualified motion/history ownership remain. | Equivalent FSR mode, render dimensions, detail, moving/disoccluded surfaces and actual history slot. |
| White foliage and brush popping. | Existing precision, invariant Position, selected descriptors, alias ownership and device-written counts were traced. No cause was established from the available source. | Private failing material, input bytes, selected image incarnation and depth/colour operands for the petals and stationary-camera bushes. No visual fix is claimed. |
| Culling authority. | Existing original input capture, survivor replay and device-resident indirect count forwarding remain. | Same-input survivor membership and actual count joined to the same producer and consumer. |
| Depth lineage. | Existing guest clip-depth mode, original depth subresources and invariant native Position remain. | Match installed position calculations and actual operands between prepass and lit pass. |
| Reports and visibility. | Existing actual report/condition operands remain. 345 preserves their cuts while extending observations. | Actual occlusion results, passed/skipped conditions and reached draws/clears. |
| Resident report operands. | Existing native predicate and report-output owners keep qualified operands on the GPU. | Reached destinations and the exact versions used by their condition consumers. |
| Conditional bodies. | 345 retains immutable shape, removes the 128-operation cutoff and keeps independent barriers at their original positions. | Image-transfer, query, event, nested and multi-program declines retain the original CPU decision where no equivalent device action is qualified. Reached original bodies are needed to extend those classes. |
| Retained outcome and proof. | Original prefix fault verdicts, producer/backing receipts and condition cursors remain. 345 adds retained shape qualification. | Setter, writer, owner and backing changes against repeated real consumers. |
| Small CPU reads. | Existing exact raw-word and visibility receipts remain. 345 supplies earlier valid receipts from more producer classes. | Repeated reads with concurrent stores, remaps and backing replacement. |
| In-batch observations. | 345 supports raw copy, fill, shader and report producers and final readers, including retained/generated command boundaries. | Producer, exact prefix receipt, CPU consumption and continuing suffix in settled Forest. |
| Exact completion point. | Existing markers or timeline points and prefix faults are extended by 345 without freeing the tail. | Original fence, event and CPU-observer variants, including faults and failed queue acceptance. |
| Invalidation and owner release. | Existing overlapping revocation and ready raw publication outside the SDK owner remain. 352 removes recorder waits under broad device ownership. | Remap, conversion, failure and finalisation behaviour, plus remaining owner hold time. |
| GPU-written inputs. | Baseline 339 already retains mapped uniforms, indices and indirect arguments. 347 and 356 extend retained input and analysis ownership. | Actual GPU writers joined to the byte versions selected by each consumer. |
| Exact transfers. | Baseline 339 supplies fixed read unions, exact known draw windows, pitched aliases, whole-block copies, overlap snapshots and exact grouped readback. 345 extends observation placement. | Partial tiles, compression, sparse holes, aliases and real consumer completion. |
| Retain mapping and effects. | 347 retains original groups and canonical effects. 350 extends geometry loans to affine runs and positive sparse pieces. | Remaining directory work and requests crossing holes keep exact vacancy coverage. Qualify work saved and actual consumers. |
| Ongoing: sampled input demand. | Existing ordered selector and CPU-generation capture remain. 353 removes repeated writer scans and 355 shares catalogue capability proofs. | Unproved varying handles, remaining catalogue work and full-lifetime costs. |
| Precise invalidation. | 348 scopes pure geometry to consumed banks. 347, 350, 353 and 355 retain owner-local proofs with their original invalidators. | Dispatch, queue, present, target and resource changes using both unchanged and changed dependencies. |
| Physical retirement. | Existing last-consumer pool retirement, submitted leases and asynchronous destruction remain. 349 fixes present failure ownership. | Image, buffer, descriptor, command and staging incarnations through finalisation and memory pressure. |
| Recorder independence. | 352 narrows pure and immutable-binding paths and shares exact admission for remaining native callbacks and initialization. | Concurrent recording, tombstones, finalisation and registry pressure. |
| Independent preparation. | 346 removes serial cold compilation from nomination and promotes original flights. 352 removes broad-owner waits in recording. Existing driver jobs retain their late consumer. | Cold-area lead actually consumed by the game and remaining source/shader/resource/driver waits. |
| Capacity and backpressure. | Existing protected queue heads remain. 346 bounds optional compilation, 349 aligns present capacity, and 351 returns claimed-job credits. | A blocked consumer and ready producer under actual upload, recorder, submission and memory pressure. |
| Submission ownership. | Existing mapped-upload capture and compatible waits/signals remain. 345 places early points inside the existing queue call. | Remaining visibility-only submits, actual flush bytes, acceptance and retirement. |
| Actual device supply. | The batch removes concrete source-side handoffs and repeated work. Existing readiness, enqueue, execution and display diagnostics remain. | Same-interval ready work, enqueue, GPU start, useful work, completion and genuine display. No timing result is inferred. |
| Work before present. | 349 admits independently acquired textures while an earlier display attempt is pending. | Original releasing producer, ready prefix, accepted source copy and display in one interval. |
| Completion and reuse. | 349 preserves each texture's copy Issue. Existing command slots and private images keep actual last-use receipts. | Full capacity, reused storage, pacing, minimisation and failures. A returned admission credit is not storage completion. |
| Close the loop. | Compatible source changes are assembled for one desktop run. | Full-speed 60 FPS movies and playable, recognisable 60 FPS Forest with correct audio, pacing and responsive input. |

Detailed source-owner evidence is in [rendering coverage](rendering-checklist-coverage.md),
[raw observations](raw-producer-observations.md),
[resident inputs](indirect-compute-driver-reads.md),
[retained projections](retained-input-projections.md),
[present ownership](present-admission-ownership.md),
[recorder ownership](recorder-owner-independence.md) and
[independent preparation](owned-shader-preparation.md) and
[imported directory ownership](imported-directory-ownership.md).

## Fritchii entries requiring current qualification

| Checklist entry | Source outcome | Remaining qualification or concrete blocker |
| --- | --- | --- |
| Blocked queue to actual producer. | Existing exact event demand, accepted producer points and ready prefixes remain. 351 removes claimed producer wrappers and credits. | Resolve Forest Q2/Q1 host queue identities and join the releasing SET through device acceptance to consumer resume. |
| Capacity needed by the producer. | Existing protected heads, original tickets and promotion remain. 346, 349, 351 and 352 remove compiler, present, recorder-credit and device-owner obstructions. | Releasing work under blocked-consumer pressure, including backing and slot retirement. |
| Exact event identity and publication. | Existing SET/ADD positions, backing incarnation, wrap comparisons, prefix verdicts and exactly-once deferred CPU ADD remain. | Original remaps, wraparound and fault variants. No substitute event model was introduced. |
| Readback at the true producer. | 345 replaces report-only early nomination with exact raw producer and final-reader coverage. | Real CPU demand, concurrent stores, prefix verdicts and continuing suffix work. |
| Present admission and image reuse. | 349 shares bounded intent and transport capacity while preserving acquired textures, source-copy receipts and actual outcomes. | Admission through genuine display, texture reuse, pressure and failures. |
| Batch ready submissions. | Existing prefix batching and compatible wait/signal groups remain. 345 retains early observation points inside that queue call. | Driver calls, command buffers, release latency and completed work over one comparable interval. |
| Host Zstd only if reached work warrants it. | 343 improves general native calls used by guest decompression. A host decoder replacement was not invented. | Private original-call captures and instruction effects are missing, including partial error writes, consumed input, dictionaries, overlaps, guest stack, registers and flags. Measure remaining decode before choosing substitution. |
| Scope global buffer reads. | 348 adds full-width constant-scaled unsigned address enclosures and constant-bank pointer forms, and shares exact selector arithmetic. | Original Forest consumers. Mutable pointer hops, signed variable products, overflow and unknown bounds retain conservative admission. |
| Demand-scoped sampled inputs. | 347 retains native input groups, 353 indexes possible writers, and 355 shares catalogue capability proofs. Existing ordered CPU generations remain. | Remaining varying-handle/catalogue work and full-lifetime costs without acquiring unused alternatives. |
| Imported objects and RADV submission cost. | 357 removes avoidable object creation in the existing optional DMA-BUF pilot and completes its gated object/enqueue diagnostics. Existing immutable directory retention is reused. | Live object count joined to actual enqueue and installed-driver/kernel cost. Packing remains conditional on a material object-count cost. |
| Physical retirement without unrelated waits. | Existing exact last-consumer retirement precedes unrelated guest waits. 349 preserves producer ownership across failed present handoffs. | Finalisation, remap, allocation failure and actual last consumers under pressure. |
| Compute wave size and reached work. | Existing enabled-stage, local-size and subgroup-limit qualification selects the installed policy. | Attribute slow Forest compute to the actual installed pipeline, launch and GPU timing while preserving guest 32-wide semantics. |
| Pipeline preparation and identity. | 346 shares exact compiler flights and demand promotion. Existing stage/library/device projection and driver-flight ownership remain. 356 carries original analysis. | Cold and warm misses, live driver calls, useful lead and original late-consumer waits. |
| Fog and mutable submission inputs. | Existing original parameter lineage and ordered capture remain. 348 keeps every consumed bank dependency. | Private CPU mutator to queue-cut, refill, sky/fog and the exact 192-byte consumer version. A captured zero is not sufficient evidence for a replacement value. |
| Mesh and depth consistency. | Existing original indirect records, resident counts, position precision, depth mode and documented mesh-userdata requirement remain. | Same-input survivor/position lineage through both depth and colour consumers. |
| Whole game. | The assembled source batch is ready for the user's original-game qualification. | Native Vulkan execution, accepted work, actual physical completions and displayed progress at the unchanged 60 FPS acceptance target. |

## Entries already checked in the starting baseline

These 22 entries retain their recorded status. They were not reimplemented or
newly declared accepted by this cloud batch. Their original scope and references
remain in the two checklists.

| Checklist | Entry | Retained implementation or conclusion |
| --- | --- | --- |
| Echora | Direct linked public calls. | Exact admitted native entries with trampoline and dynamic fallback. |
| Echora | Original procedure continuations. | Original unwind/execution boundaries, entries, guards and side exits. |
| Echora | Vector and FP fallbacks. | Native common cases and original exceptional value-only helpers. |
| Echora | Scheduler continuity. | Original live admission, horizon and parked-call ownership. |
| Echora | Guest names and relocations. | Original module inspection and inventory tools. |
| Echora | Vertex broadcast election. | Shared active-lane election with lane-addressed reads retained. |
| Echora | Grouped shader bounds. | Qualified aligned 64-bit reads and ordered split-access fallback. |
| Echora | Matrix and subgroup hardware. | Qualified native F16 cooperative matrices and subgroup policy. |
| Echora | Attachments, mips and volumes. | Original ordinals, holes, selected subresources and packaged layout. |
| Echora | Indirect mesh arguments. | Actual device-written canopy and shrub counts. |
| Echora | Captured shader diagnosis. | Original compaction input/output and first-consumer capture/replay. |
| Echora | Original shader inventory. | Authenticated original overlay and offline inventory. This does not prove live translation coverage. |
| Echora | Report batching. | Deferred resolves, ordered SUM/alias handling and original timestamp indices. |
| Echora | Exact overlap. | Actual report intersections and required opaque/observation cuts. |
| Echora | Recorded list lifetime. | Lookup revocation separate from child and accepted-work ownership. |
| Echora | Descriptor generations. | Original slot/resource generations retained through admitted consumers. |
| Echora | Guest payload import pilot. | Prior immutable-snapshot pilot did not justify replacing resident seeds. |
| Echora | Setter tag cache comparison. | Packed setters have no property-map/tag-hash layer to replace. |
| Echora | Ready prefix transport. | Early prefixes inside original reservations with original wait dependencies. |
| Echora | Asynchronous present. | Original fixed-storage admission separate from copy/display, with virtual fallback. 349 extends capacity. |
| Fritchii | Zstd sequence continuation. | All 13 original entries retain live admission, preemption, fault and side-exit rules. |
| Fritchii | Changed pages to affected images. | Exact changed ranges nominate intersecting image incarnations without a catalogue scan. |

## Validation and desktop handoff

The combined host and native lifter binaries pass:

```sh
cargo check -p host -p lifter --features lifter/native --bins --locked --offline
```

Checks use Rust/Cargo 1.100.0 and real glslang and SPIR-V Tools prerequisites.
Each owning pass also ran its scoped compiler and formatting checks. Touched
handwritten Rust files remain below 500 lines, and the integrated diff has no
whitespace errors or unresolved merge markers. No synthetic test or game run
was used to infer acceptance.

The native suspension format changes in 343 require a matching regenerated
guest product. The normal strict emission identity hashes the compiler source
boundary and invalidates the complete old module set before reuse. Mixed
execution-object reuse and native layout selection have separate exact source
and object checks. See [native call retention](native-call-retention.md).

The meaningful next result is the user's desktop run of this assembled branch.
Compare the same original movie and Forest work, and join completed work to
actual displays. Use the existing capture contracts for any visual regression
or remaining 2 FPS interval. The private original-call and failing-scene inputs
are absent from this source snapshot, so Zstd substitution and the remaining
visual cause investigations are concrete open work, not completed fixes.
