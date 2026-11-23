# Echora transfer checklist

Echora reached a recognisable forest and reported roughly 2 to 14 FPS after removing waits, copies and serial handoffs. Later reports reached roughly 20 FPS in its first 3D scene. Our forest remains far below the 60 FPS target. The reported rates are not a matched benchmark of our build, but they make Echora's working paths mandatory investigation, not optional inspiration.

Reference: `/home/igorw/Server/Frameworks/zelda-references/echora`, `main` at `e74dbd5`. Commit IDs below are in that repository. It is a read-only reference. The historical measurements are Echora's and may overlap or use different scenes and versions.

## Completion rules

- [ ] Assign each unchecked group to an owner and keep that owner through integration and real-game validation.
- [ ] Inspect the cited implementation and trace the corresponding real Zelda path through our producers, consumers, ownership and physical completion.
- [ ] Replace or extend our path when it retains the same waste or fails the required semantics. A similar type, feature flag, cache or intended architecture is not completion evidence.
- [ ] Keep guest work, ordering, faults, visibility and resource lifetimes correct. Record actual fallback and capability limits. Never fake completions or skip guest operations.
- [ ] Close each item only with a link to the owning change and decision-relevant real-workload receipt, or a specific source and workload finding that rules out the mechanism and names the alternative that satisfies the same outcome. An unmeasured resemblance is not a finding.
- [ ] Validate compatible changes as an assembled batch against a suitable baseline. Report removed work and actual displayed FPS separately. Do not attribute unmeasured individual speedups or add overlapping timings.
- [ ] Keep private game inputs, captured shader contents and private runtime data out of this document. Link their private receipt locations when needed.

The scope is the game's full-speed 60 FPS target with usable rendering, correct audio, responsive input and frame pacing. A local subsystem improvement does not close whole-game acceptance.

## GPU reports, predicates and rendering cuts

- [ ] **Resident report operands.** Trace each real report producer through its condition consumer. Remove GPU-to-CPU-to-GPU round trips where the GPU can consume the original data. References: `64a2e6a`, `faea6dc`, `918bc93`, `1466d11`.
- [x] **Report batching.** Reports resolve at their actual consumer or completion cut. References: `8bcc4e0`, `3004edc`. `feb12b14` resolves disjoint reset phases in device lanes while keeping the original ordered resolver for live SUM, aliases and fused compares. The Forest capture `20261123T144612.297355Z-performance` reached 232 parallel chunks and 3,617 lanes in the first 17 displayed intervals. `9a58b0da` packs timestamp slots without changing source-local indices. Against `20261123T143331.885651Z-performance`, two matched finish cohorts went from at least two timestamp WAIT copies each to one. The pairs kept five and two reports respectively, with the same reset and precise-count query totals. All 247 timestamp-bearing single-chunk batches in the integrated interval issued one timestamp copy each. This does not establish a frame-wide copy or FPS reduction.
- [x] **Exact overlap at the native cut.** A comparison or gate observes pending reports only when its actual bytes overlap. Known image transfers use their exact raw range. Opaque effects, CPU and event observations, guest barriers and completion retain their required cuts. Reference: `3dd5219`.
- [ ] **Conditional bodies.** Classify the real operations behind device-gate declines. Move suppressible guest actions onto a correct native conditional path, or split independently valid preparation from the gated action. Preserve skipped writes, original operands and aliases. References: `918bc93`, `1466d11`.
- [ ] **Retained outcome and proof.** Compare Echora's queue-owned GPU result with our predicate and producer proofs. Carry the right decision or original evidence until its actual setter, writer, owner or physical storage changes. Reference: `dca222c`. `4b580ef2` indexes pending writers once at the ordered issue prefix instead of revisiting that prefix for each predicate address. The Forest captures in `20261123T141203.452581Z-performance` and `20261123T142809.665466Z-performance` keep attempt counts comparable while removing over 98% of program visits per completed interval. Native condition lifetime and the remaining host predicate fallbacks are separate.
- [ ] **Validate the whole forest route.** Count reports, query resolution batches, physical rendering cuts, actual predicate CPU waits and completed displays over the same interval. A recorded device gate or a batching type alone does not establish that the old path is gone.

The `20261123T103540.672403Z-performance` forest receipt recorded 40,114 reports and 18,515 query-output rendering cuts across 22 completed intervals. A separate predicate trace recorded 195 transfer-body declines followed by producer waits and CPU decisions. These are starting evidence, not interchangeable counts or proof of individual speedup.

## Work supply, submission and retirement

- [ ] **Independent preparation.** Trace guest admission through recording, resource and shader preparation, ordered issue and device enqueue. Remove broad ownership or worker joins that hold independent work. Reference: `740b907`. `6d4fa94a` and `d65182fd` move immutable shader analysis off ordered realisation. The `20261123T141952.577703Z-performance` transition joined 54 required waits to their original worker and source. Indexed analysis accounted for 3,775 ordered-thread samples in the previous capture and one in this one. The original image-input stall remains, at 465 ms in that capture.
- [ ] **Ready prefixes.** Publish each ready prefix in guest order while later work is still prepared. Batch work already available at the physical owner without requiring a frame or group to fill. References: `abe21db`, `e175daa`.
- [ ] **Capacity and backpressure.** Examine submission slots, upload and descriptor storage, retained products, queue credits and actual memory headroom as one lifetime system. Increase host-policy capacity where it limits overlap. Publish ready work before capacity is full. Reference: `fed8930`.
- [ ] **Physical retirement.** Retain old image, buffer, descriptor, command and staging incarnations until their actual last device consumer completes. Do not wait for unrelated work merely to replace or resize an object. References: `492d45a`, `6e73644`.
- [ ] **Submission ownership.** Separate recording, queue acceptance, physical completion and guest-visible events. Remove driver-submit or notification handoffs that block ready preparation. Reference: `714b852`.
- [ ] **Actual device supply.** Join enqueue, GPU start, actual work, completion and genuine display in the same scene. Distinguish an empty device queue from a queue occupied by costly work. Compare Echora's 100-item and 200-item experiments without adopting a fixed threshold as a substitute for readiness. Reference: `abe21db`, `crates/echora-gpu/src/renderer.rs`.

## Present, events and CPU visibility

- [x] **Asynchronous present.** The original fixed-storage present slot now enters the queue separately from its eventual copy and WSI display. References: `6e1d701`, `dd127ac`. `ebc0ce33` joined the original admissions to their actual copy receipts and displays. The close fix `4dae9fc6` passed deliberate close in `20261123T135922.621601Z-performance`. `c55b812c` made the queue path standard, with the virtual-storage fallback retained. The default path displayed the Forest and closed cleanly in `20261123T141203.452581Z-performance`. Earlier producers and frame throughput remain separate items below.
- [ ] **Exact completion point.** Bind each fence, event and CPU observer to the producer that actually releases it. Later unrelated work must not widen its receipt. References: `bd33f63`, `a548381`.
- [ ] **In-batch observations.** Investigate whether a real early observation can carry visibility, completion and fault verdict at its original producer cut without another physical submission. Echora's host-observable event is one design, not permission to signal completion early. Reference: `af6ca5a`.
- [ ] **Small actual CPU reads.** Join each helper release to the original writer, byte range and real CPU observer. Fuse or share necessary releases with the existing producer where justified. Do not add speculative releases to every writer. References: `af6ca5a`, `5d797df`, `5a32be2`.
- [ ] **Invalidation and owner release.** Separate mapped-range invalidation from actual CPU observation. Wait for required producers outside broad SDK and memory ownership. References: `ef4935b`, `9ce2e37`.
- [ ] **Trace the work before present.** Attribute the actual GPU work and dependencies ahead of late presents. A prompt wake or an earlier marker cannot make an unfinished producer finish sooner.

The title/menu trace joined 36 of 36 explicit waits to their actual present writer. One interval also crossed two serial 16-byte host-release submissions. These are different dependency classes and must be resolved at their original owners.

## Resident inputs and exact resource effects

- [ ] **GPU-written inputs.** Trace real forest uniforms, indices and indirect arguments from their writers to native consumers. Eliminate copies and CPU waits where the original resident source can be consumed in device order. References: `dc979f0`, `9f5ba9d`.
- [ ] **Culling authority.** Select indirect counts from the actual latest producer and backing incarnation. Echora's stale copy hid foliage and particles. Reference: `0eed0cb`.
- [ ] **Exact transfers.** Restrict uploads, clears, copies and observation to actual consumed or overwritten bytes. Preserve holes and overlapping aliases. References: `e014953`, `43ec687`.
- [x] **Guest memory import.** The `c594f852` pilot substituted imported host snapshots for one proven read-only graphics-storage class. Over 19 completed intervals, the same executable accepted 145 imported draws in 78 batches. It replaced about 0.47 MB of graphics-storage seed copies with 0.43 MB of host snapshots on non-device-local memory. That did not justify replacing resident seeds on this route. The payload pilot was removed. Receipts: `20261123T143331.885651Z-performance` and `20261123T144126.286149Z-performance`. A direct import from an existing immutable file-backed generation would be a different experiment. Reference: `crates/echora-gpu/src/renderer.rs::import_file`.
- [ ] **Retain mapping and effects.** Carry immutable geometry, page-table projections and accepted physical effects through producer, preparation and issue. Reopen only the mapping or ownership facts that changed. References: `079d6bb`, `25e05a3`.
- [ ] **Measure real traffic.** Count completed copies and bytes, current placement, releases and consumer completion. Occupied VRAM, an imported handle or a cache hit is not proof of useful device memory work.

## SDK ownership and repeated state work

- [ ] **Recorder independence.** Trace command-buffer registration, setters, recording and finalisation under concurrent real queues. Remove device-wide ownership from independent work, keeping original incarnations and finalisation semantics. References: `9967afa`, `1b8b1bd`.
- [ ] **Descriptor generations.** Retain old descriptor and resource versions through their actual consumers. Queue replacements in order without finishing unrelated replay. References: `1d8b681`, `d1de450`.
- [ ] **Precise invalidation.** Preserve texture and binding products across unrelated dispatches, queue switches, presents and target changes. Revalidate the owners and ranges that actually changed. References: `4ac6645`, `f68c365`, `3b537c5`, `ce2584e`.
- [ ] **Setter and state transitions.** Find any repeated full state hash, comparison or reconstruction in our actual setter-to-consumer chain. Remove it at the original mutation and ownership boundary. Reference: `466d858`.
- [ ] **Scheduler continuity.** Trace reached guest yields, core grants and callback transitions. Lend existing scheduler authority only while the original owner, priority, waiter and horizon proofs remain valid. Reference: `f741102`.

## Guest CPU and shader execution

- [ ] **Direct hot guest calls.** Follow real sampled call chains across native regions, dispatch and SDK stubs. Remove intermediate lookups, trampolines and avoidable state exchange where the target and effects are proved. References: `1d1f03e`, `72b2b3b`.
- [ ] **Cross-region continuations.** Extend native execution across artificial region boundaries where the real control flow permits it. Preserve preemption, overrides, faults, dynamic targets and the original fallback. Reference: `a222681`.
- [ ] **Vector and FP fallbacks.** Identify reached slow FP and SIMD paths in forest guest code. Keep ordinary lanes native where exact exceptional lanes, flags and rounding can be preserved. References: `ca3fda4`, `938447f`, `148e07f`.
- [ ] **Hot text layout.** Compare profile-qualified code order and actual instruction-cache or TLB behaviour. Prove huge-page backing before attributing a result to huge pages. References: `bc4cf7e`, `de3bcb9`.
- [ ] **Vertex uniform broadcasts.** Inspect reached forest shaders for proven uniform values currently sent through subgroup broadcast. Replace the broadcast only under a valid uniformity proof. Reference: `85216c8`.
- [ ] **Grouped shader bounds.** Compare actual emitted native code for aligned multiword accesses. Share a bounds check where the original access and fault semantics permit it. Reference: `a126b1b`.
- [ ] **Matrix and subgroup hardware.** Join physical support, enabled device features, actual shader selection and executed GPU work. Compare cooperative matrix staging and retained accumulators on reached programs. References: `bf7adea`, `efc65b5`.
- [ ] **Measured executed paths.** Compare actual installed shader and guest-code identities, execution or samples, and completed work. Static code size, supported capability and synthetic results do not establish a game improvement.

## Forest rendering correctness

- [ ] **Recorded list lifetime.** Keep load-time state lists and vertex-stream state until the guest's actual recording-memory reuse or invalidation. Reference: `7f66c73`.
- [ ] **Indirect mesh and culling.** Preserve the guest's one-dimensional mesh count, producer-to-consumer ordering and latest source authority. References: `571d61b`, `518892a`, `0eed0cb`.
- [ ] **Depth lineage.** Match depth prepass and lit-pass storage and preserve consistent position calculations. Keep guest clip-depth mode. References: `bade71e`, `c3126ff`, `8ab19fa`.
- [ ] **Reports and visibility.** Execute real occlusion reports, conditional draws and clears without assuming visibility or dropping guest work. Reference: `337198f`.
- [ ] **Attachments, mips and volumes.** Preserve attachment ordinals and holes, selected mip and array layers, and the full 3D volume. References: `6039671`, `887d714`, `79c89b6`.
- [ ] **Sampler and geometry limits.** Preserve depth comparison, border colour, packed formats and all valid instance counts. References: `8ecafda`, `d2c7842`, `0926ac1`.
- [ ] **Transient aliases.** Resolve each image use against the correct ordered storage, format and incarnation. Do not sample a later image merely because it shares an address. References: `1ebed95`, `0ec808a`. Verified one complete Forest chain: Composite consumed the earlier HDR image, Pack overwrote the same backing as RGB9E5, and Neural consumed that later image. `e198b949` removed both preservation transfers before the full Pack overwrite. This does not close other alias classes.
- [ ] **Compressed alias production.** Follow integer-view writes to compressed image consumers, including the actual required copy and visibility. Reference: `fc66bf5`.
- [ ] **Real completion and reuse.** Do not let guest frame parameters or storage be overwritten before the actual prior consumer is done. Reference: `66d8fe1`.
- [ ] **Reconstruction quality.** Verify the selected scene dimensions, original camera and temporal inputs, and reconstruction output against the real target. Echora's adaptive-resolution and fixed-resolution paths are separate from our selected FSR Quality path. Reference: `6d822f3`, `docs/limitations.md`. Original guest projection and depth-qualified history reuse passed targeted real held and moving Forest checks in `87521b94`. Static detail and equivalent full-scene rendering still need work.

## Investigation workflow

- [x] **Guest names and relocation tooling.** `4f494ac2` adapts Echora's `procname.rs`, `importname.rs` and `segment.rs` workflow in `compiled-guest/tools/inspect-nso.py`. Verified on the real Zelda dump: a known main RELR slot, the `memcpy` jump slot, SDK name candidates and private segment extraction. Static results do not prove reached calls. The runtime joins for AA and other guest choices remain open under their respective items.
- [ ] **Captured shader diagnosis.** Compare the Forest foliage compactor's executed candidate membership and mesh arguments. The [PASS12 capture procedure](forest-pass12-replay.md) separates replaying Rust's admitted Vulkan shader in Echora's interpreter from comparing the two runtimes' executed work. Neither comparison is complete.
- [x] **Whole-game shader source inventory for the loaded update.** The prepared RomFS index exactly matches the authenticated NUP base-plus-update overlay, including 225 base-only paths. An independent parse matched all 100,091 BNSH variations and 10,517 BAHS variants to the offline inventory by declaration owner and ordered control-plus-code identity, including task pairing. The 115,699 non-media RomFS extents outside discovery selection contained no valid BNSH or declared BAHS programmes. The four loaded ExeFS modules contained neither format. Echora scans both packages separately and keys stages by code alone, so its total is not the equivalent-work baseline. No discovery change is needed for this overlay. Superseded base extents, media, other encodings and runtime-created shaders are outside this comparison. Source inventory does not prove translation coverage or live pipeline readiness.
- [ ] **Close the loop.** Integrate compatible work, run the shortest representative real route and continue until the forest meets the acceptance target or a concrete external blocker is established.
