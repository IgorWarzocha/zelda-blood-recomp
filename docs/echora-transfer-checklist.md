# Echora transfer checklist

Use the read-only `/home/igorw/Server/Frameworks/zelda-references/echora` checkout. Short reference IDs below identify Echora commits. Work alongside the [Fritchii checklist](fritchii-transfer-checklist.md). Give overlapping items one owner and one shared original-workload check. Close a row only when representative evidence covers its stated scope. Keep the next action here and the measurements with the capture.

[Current implementation batch and complete row ledger](checklist-implementation-batch.md).

## Guest execution

- **Ongoing: hot native execution.** Follow reached calls and continuations to avoid redundant admission, clocks and state exchange. Preserve override checks, preemption, and each original public entry.
- [ ] **Hot text layout.** Compare equivalent ordinary RX products, then isolate backing with the same ELF. Check wider scene coverage, instruction fetch, actual huge-page backing and startup costs. See [native text layout](rust-native-text-layout.md). References: `bc4cf7e`, `de3bcb9`.
- [x] **Direct linked public calls.** Live admission can lend the exact native entry and skip repeat bridge lookup. Keep the trampoline and dynamic fallback. References: `1d1f03e`, `72b2b3b`.
- [x] **Original procedure continuations.** Group eligible procedures under their original unwind and execution boundaries. Keep original entries, guards and side exits. Reference: `a222681`.
- [x] **Vector and FP fallbacks.** Lower common scalar and packed operations natively. Exceptional values keep the original value-only helper. References: `ca3fda4`, `938447f`, `148e07f`.
- [x] **Scheduler continuity.** Lend live ownership and horizon to eligible checkpoints, yields and core queries. Parked calls retain admission through wake and core grant. Reference: `f741102`.
- [x] **Guest names and relocations.** Inspect original names, imports and segments with `compiled-guest/tools/inspect-nso.py`. Reached calls still need runtime attribution.

## Shader lowering and rendering

- [ ] **Sampler and geometry limits.** Native admission now qualifies source depth comparison against the physical sampled format and lends covered immutable catalogue proofs. [Vertex admission PR 344](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/344) adds supported instance divisors, exact vertex-format support and retained fetch bounds. Zero direct counts retain their operation without a fetch. Check reached border colour, packed formats, stencil, reduction, task-stage combinations and actual instance operands. See [sampler qualification](retained-sampler-qualification.md) and [rendering coverage](rendering-checklist-coverage.md). References: `8ecafda`, `d2c7842`, `0926ac1`.
- [ ] **Transient aliases.** Alias issue now consumes original effect owners without a material geometry cache, split segments or composite readiness certificates. Qualify sparse material selection, exact replica invalidation and original row fallbacks on the assembled workload. Match image views to ordered storage, format and incarnation. Do not sample a later image at the same address. References: `1ebed95`, `0ec808a`.
- [ ] **Compressed alias production.** Join integer-view writes to actual compressed sampling, including required copies and visibility. Distinguish qualification behind a predicate from executed samples. Reference: `fc66bf5`.
- [ ] **Reconstruction quality.** Compare equivalent scene detail, render dimensions, original camera and depth-qualified history under the selected FSR path. References: `6d822f3`, Echora's `docs/limitations.md`.
- [ ] **White foliage and brush popping.** Revisit white petals beside the Talk prompt and bushes that pop with the camera stationary.
- [ ] **Culling authority.** Join input versions, survivor membership and the actual indirect count to the original producer. Keep count forwarding separate from visibility. Reference: `0eed0cb`.
- [ ] **Depth lineage.** Match original prepass and lit-pass depth storage and position calculations. Preserve guest clip-depth mode. References: `bade71e`, `c3126ff`, `8ab19fa`.
- [ ] **Reports and visibility.** Native tapes group adjacent compatible draws under one exact generated execution and precise query. Whole programmes and mixed draw spans share one retained execution owner and original query leases. Counters now share the report executor, removing their individual sum pipelines, scratch buffers and separate clockless resolver. Integer-only capability preserves counters without a calibrated clock or Float64. Deferred same-counter resets retain the original output cut. Qualify reports, clockless predicates, clears, query reuse and displayed Forest progress on the assembled batch. Reference: `337198f`; Refs #354.
- [x] **Vertex broadcast election.** Share the unchanged active-lane election. Lane-addressed inputs keep their shuffles and reads. Reference: `85216c8`.
- [x] **Grouped shader bounds.** Qualified aligned `LDG.64` uses one eight-byte check and vector load. Split accesses retain ordered scalar checks. Reference: `a126b1b`.
- [x] **Matrix and subgroup hardware.** The known matrix pipelines select native F16 cooperative 16 × 16 × 16 with subgroup 32. References: `bf7adea`, `efc65b5`.
- [x] **Attachments, mips and volumes.** Preserve attachment ordinals and holes, selected mips and layers, full volume and the explicit packaged eight-layer layout. References: `6039671`, `887d714`, `79c89b6`.
- [x] **Indirect mesh arguments.** The reached canopy and shrub draws consume their actual device-written counts. Foliage classification remains separate. References: `571d61b`, `518892a`, `0eed0cb`.
- [x] **Captured shader diagnosis.** Both backends can capture and link the real compaction output to its first mesh consumers. [PASS12 replay](forest-pass12-replay.md) requires matching input bytes before comparing culling.
- [x] **Original shader inventory.** The authenticated base-plus-update overlay matches the offline BNSH and BAHS inventory, including base-only paths and paired stages. This does not establish translation or live pipeline coverage.

## Reports, events and CPU observations

Source coverage and the remaining workload checks are mapped in [raw producer observations](raw-producer-observations.md). Exact cuts now include copies, fills, shader buffer writes and final readers. Conditional shape is retained with its source. These rows remain open for original-game qualification.

- [ ] **Resident report operands.** Follow each real report to its condition consumer. Keep GPU operands resident where qualified. References: `64a2e6a`, `faea6dc`, `918bc93`, `1466d11`.
- [ ] **Conditional bodies.** Inspect reached declines, including image, report, event and nested actions. Split only preparation independent of the gate. Preserve skipped writes, original operands and alias ownership. References: `918bc93`, `1466d11`.
- [ ] **Retained outcome and proof.** Compare Echora's queue-owned result to native condition and producer receipts. Invalidate on the original setter, writer, owner or backing change. Reference: `dca222c`.
- [ ] **Small CPU reads.** Join exact bytes to the original writer and observer. Reuse accepted visibility only within its current byte authority. References: `af6ca5a`, `5d797df`, `5a32be2`.
- [ ] **In-batch observations.** Qualify the new [raw producer cuts](raw-producer-observations.md) through actual copy, fill, shader and report consumers. Keep visibility and prefix faults independent of full physical retirement. Reference: `af6ca5a`.
- [ ] **Exact completion point.** Extend coverage to the actual fence, event and CPU-observer variants, including faults. Later work cannot widen the original receipt. References: `bd33f63`, `a548381`.
- [ ] **Invalidation and owner release.** Separate invalidation from actual CPU observation. Extend waits outside broad SDK and memory ownership while retaining required producer authority. References: `ef4935b`, `9ce2e37`.
- [x] **Report batching.** Resolve at the actual consumer or completion cut. Parallelise disjoint reset phases and keep ordered handling for live SUM and aliases. Pack timestamp slots without changing their source indices. References: `8bcc4e0`, `3004edc`.
- [x] **Exact overlap.** Known gates, comparisons and raw transfers acquire pending reports at their actual intersections. Opaque effects and real observation or completion boundaries retain their cuts. Reference: `3dd5219`.

## Resources and traffic

- [ ] **GPU-written inputs.** Carry actual uniforms, indices and indirect arguments from their writer to the native consumer without CPU round trips. [Resident inputs](indirect-compute-driver-reads.md) now carry the stage template's admitted analysis through publication, sharing source and artifact compatibility between sparse reads and driver mirrors. Original writer-to-consumer joins remain for desktop qualification. References: `dc979f0`, `9f5ba9d`.
- [ ] **Exact transfers.** Restrict uploads, clears, copies and observation to consumed or overwritten bytes. Preserve holes, overlap and conversion semantics. Check partial tile and compressed routes through consumer completion. References: `e014953`, `43ec687`.
- [ ] **Retain mapping and effects.** [Retained projections](retained-input-projections.md) lend original bank, window, hint and material groups through current `StagePacket` components. Native hazards and tape witnesses use selected original rows without a group, launch or region effect union. Launch preparation selects the binding first and borrows its original attachment effects, removing the independent target cache and weak effect reconstruction. Mixed streams retain the tape entry proof through later write hazards and reuse the first prepared entry sequence on whole-tape decline. Contained windows retain their affine mapping loans. Check remaining directory work, holes, changed-source invalidation and actual Forest work. References: `079d6bb`, `25e05a3`; Refs #354.
- **Ongoing: sampled input demand.** Ordered issue borrows original physical rows and selected groups. Immutable point/body writer supersets can deny optional selector loans; current registration and byte authority remain separate. Check remaining catalogue work and unproved varying handles beyond the [qualified ordered selector](sampled-image-demand.md). Refs #354.
- [ ] **Precise invalidation.** Exact-source tape replay stays ahead of expansion. Other hits now qualify current operands against the retained native plan without rebuilding a temporary `Input`, image signatures or regions. Changed canonical image-use owners reopen cold admission. Comparisons execute at their original positions without a moved-preamble planner, while report/compare fusion remains. Ordinary generated runs and tapes publish original fragments directly. Completed preprocess remains reusable only when final explicit tokens agree. Qualify changed backing, bindings, dispatches, presents, targets and the dispatch/reuse tradeoffs on the original workload. References: `4ac6645`, `f68c365`, `3b537c5`, `ce2584e`; Refs #354.
- [ ] **Physical retirement.** Follow old image, buffer, descriptor, command and staging incarnations to real last use. Move unnecessary destruction and allocation waits off ordered issue. References: `492d45a`, `6e73644`.
- [x] **Recorded list lifetime.** Registry removal revokes lookup without destroying the original lists owned by child calls or accepted work. Reference: `7f66c73`.
- [x] **Descriptor generations.** Admitted books retain original slot and resource versions. Replacing a slot revokes the prior generation without draining unrelated replay. References: `1d8b681`, `d1de450`.
- [x] **Guest payload import pilot.** Imported host snapshots did not justify replacing resident seeds. An immutable file-backed source would be a different class.
- [x] **Setter tag cache comparison.** Packed guest setters have no property map or tag hash to replace. Executable-key reconstruction stays under precise invalidation. Reference: `466d858`.

## Work supply and retirement

- [ ] **Recorder independence.** Extend exact-recorder ownership to reached resource-dependent callbacks and registry pressure. Preserve finalisation and old incarnations. References: `9967afa`, `1b8b1bd`.
- [ ] **Independent preparation.** Join remaining real source, shader, resource and driver waits to the late consumer. Promote required producers, including [first-needed pipelines](startup-pipeline-demand.md), and keep independent recording off broad owners. Backend shader creation shares one module admission across hardware, heap and library consumers. Sealed launches can lead exact shader work from immutable inputs, including fragment selectors/targets and already typed descriptor-book rows. Measure used lead and unresolved waits in a fresh area. Reference: `740b907`.
- [ ] **Capacity and backpressure.** Qualify [protected heads and shared credits](ordered-command-capacity.md) under pressure, including exact removal of issuer-claimed recorder entries. Include submission slots, occupied storage, required jobs and real retirement. Reference: `fed8930`.
- [ ] **Submission ownership.** The original `SyncPlan` now qualifies each native prefix once and drains accepted occurrences only after every sync point binds. Incorporate compatible mapped flushes at the original prefix. Attribute remaining visibility submits and retire using actual receipts. Reference: `714b852`; Refs #354.
- [ ] **Actual device supply.** Join readiness, enqueue, GPU start, work, completion and genuine display. Distinguish queue starvation from costly issued work. Reference: `abe21db`.
- [ ] **Work before present.** Qualify [bounded present admission](present-admission-ownership.md) through ready work, accepted source copies and actual display. Attribute remaining late work to its real releasing producer.
- [ ] **Completion and reuse.** Confirm real retirement before overwriting guest frame parameters or storage, including each queued present texture's own copy receipt. Reference: `66d8fe1`.
- [x] **Ready prefix transport.** Prefixes can publish between cold captures inside the original reservation. Original wait dependencies stay intact. References: `abe21db`, `e175daa`.
- [x] **Asynchronous present.** Original fixed-storage presents can admit separately from copy and display. The virtual-storage fallback remains. References: `6e1d701`, `dd127ac`.

- [ ] **Close the loop.** Integrate compatible work and measure reached paths, completed transfers and displays on the same real interval. Continue through full-speed 60 FPS movies and playable 60 FPS Forest with correct audio, frame pacing and responsive input.
