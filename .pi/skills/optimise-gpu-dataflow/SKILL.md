---
name: optimise-gpu-dataflow
description: "Use for GPU submission gaps, repeated uploads or readbacks, broad hazards, resource residency and physical retirement."
---

When useful hardware utilisation is an explicit objective, pursue sustained GPU
memory execution alongside user-visible throughput. Trace resident data through
physical placement, representation, dependencies and actual device consumers.
High allocation occupancy with low automatic memory activity while the target
is missed calls for architectural investigation. Report removed avoidable
traffic and useful device work separately from capacity, clocks and activity.

While the workload remains below its target, treat the current architecture as provisional. Retain changes that demonstrably remove transfers, repeated host work or residency constraints even if one run is slightly slower. Count those savings as architectural progress while reporting actual completion rate separately. Keep genuine work and a usable rendered result; reverse for an invalid mechanism or persistent obstruction, not a small local FPS movement alone.

Scope the pass across resource production, residency, dependency planning and native consumption. Use delayed draws, copies and presentations to identify the recurring class, then remove its related host work and handoffs together. Retain GPU products end-to-end and move all compatible consumers to them in the same batch. Validate the assembled dataflow; individual edits need separate experiments only for a material uncertainty or regression. A gap before enqueue belongs to supply; a queued gap needs dependency or execution evidence. Completion envelopes are not GPU busy time.

For RADV implementation details, use the read-only Mesa checkout at server `~/Frameworks/mesa` or desktop `~/Server/Frameworks/mesa`. Match its revision to the installed driver before attributing a reached operation.

Treat low core or memory clocks and power as signals to trace useful work supply, residency and dependencies. Read current and averaged graphics and memory clock fields separately, with their units, policy and power limits, over the same displayed interval. A bounded stock-policy comparison can quantify device service sensitivity; use the result to remove the handoff or host work that still leaves the device waiting. VRAM occupancy is allocated capacity, separate from memory-controller activity and transferred bytes; high clocks or occupied memory do not establish useful utilisation. Firmware activity, device timestamp envelopes and shader occupancy measure different things. Judge the outcome by useful device work and actual completions.

When an assembled batch fails, identify the exact failing operation and establish which changed path it executed before expanding diagnostics around a suspected mechanism. Use a bounded real-input comparison of coherent ownership classes when existing evidence cannot distinguish them. A zero diagnostic count excludes a route only after source selection, propagation and completion reporting are verified. Keep this regression isolation separate from per-edit performance benchmarking.

Audit actual guest work against native feature coverage. Check render and upscale extents, sampled mips, compression, shading-rate combinations, arithmetic widths and subgroups against primary hardware/API documentation. Join differences to issued recipes and completed programs. Preserve deliberate user quality settings. Trace values reaching an executed output rather than counting declared alternatives. A refined rate palette is not measured pixel coverage, and a decode fallback is not evidence of repeated steady-state decoding.

Follow the bytes and challenge each representation change. Try an existing resident source before forcing a CPU round trip. Different layouts, partial overwrites and a busy renderer do not themselves require CPU materialisation. Name the consumer or hardware constraint that does. A copy can still be worthwhile when it releases a more expensive dependency.

GPU indexing does not by itself make descriptor storage persistent. Check whether draws still reconstruct snapshots or allocate descriptor-sized holes around a sparse selection. Let the original catalogue, view or sampler own stable storage where the native mapping permits it. Keep per-invocation indices and exact selected access effects separate. Publish real changes and retain every consumed cell and index-table version until physical completion. Preserve the current directory, null/fault guards, resource admission and alias authority; an earlier published cell grants none of these. Use actual capability limits and move the consumer to the resident product, without adding another handle directory or synchronous GPU-to-CPU request.

Carry a complete immutable binding array from its original catalogue through material selection and native execution. Let that owner retain the completed table, preserving device, kind, count and ordinal origin. Lend the table directly instead of flattening, regrouping or republishing unchanged rows. Retain actual targets through command completion, and keep owner-local native products free of back-references that form cycles. Mixed suppliers and unsupported native mappings retain explicit composition.

For a selected sparse binding, let its original scalar-layout owner nominate one current ordinal-table generation beyond short-lived wrappers. Qualify selected descriptor cells separately and retain consumed versions until completion. Keep sparse metadata local to changed pages and batch adjacent new words without rewriting published values or untouched holes. Count successful reuse separately from nomination loans, and compare actual CPU service and retained metadata with publication counts.

When an operation is proven read-only and alias-free, consider binding its
complete immutable captured input directly instead of seeding a mutable pool.
Keep fresh fault, dependency and lifetime checks; the capture grants no pool
authority. For conversion, write directly to the final owner only when exact
coverage and store granularity preserve untouched bytes; otherwise use scratch.
For a complete overwrite, ask whether the old contents are actually consumed.
Transfer ownership only for the proven overwritten footprint after recording;
preserve earlier readers, pending publications, aliases and untouched bytes.

For attachment feedback, establish which draw's contents the guest samples.
Reading the live attachment in raster order is not equivalent to sampling a
pre-draw snapshot. If the old version is required, retain it or take a device
copy at that boundary; a barrier alone cannot recover overwritten pixels.

Distinguish actual attachment writers from physical store policy. A pipeline
which masks writes can still acquire a false write dependency when the native
attachment always uses STORE. Merge every shader and attachment alias before
qualifying an unwritten aspect. LOAD/NONE preserves that read-only instance
without a store access; it is safe only while no draw or helper writes the
aspect. Keep its real read stages and access, retain STORE for writers, and end
rendering before a policy change. Carry the proof with the admitted binding
rather than rescanning materials at every draw.

Qualify optional device paths from the actual selected inputs. A catalogue containing deferred alternatives does not make already-ready selected rows unavailable. Retain the exact chosen binding and dependency product through physical consumption. When exact selection is unavailable, lend an existing complete product only under its original proof; otherwise preserve the authoritative continuation instead of constructing a full catalogue. Carry captured selector proofs across new submission boundaries without re-reading mutable memory. Extend an owned ordered cut only with newly admitted operations instead of replaying the accumulated prefix at every condition. Exclude pending writes from fresh CPU seed reads. If a declined optional body leaves independently valid preparation, give that work genuine submission and completion ownership.

Carry exact ranges, access intent, subresources, generations and physical identity through every layer. Canonicalise compatible declarations for one operation before updating hazards. Preserve real holes, overlapping aliases and outstanding readers. A read-only handle can alias a writer. Unknown access retains the authoritative path.

Schedule readiness at actual operation and resource dependencies. Completion signals describe prior work; they do not request permission to prepare an entire frame. Keep independent draw, compute and upload preparation moving within bounded retained lifetimes. Stream each completed prefix in original command order while later jobs run, then batch available work at the submission owner. Avoid group-wide joins or arbitrary publication thresholds that hold earlier ready products, and avoid an extra CPU/GPU handshake per object. Preserve real ordering, first faults and storage reuse dependencies.

Carry predicate decisions, resource admission and completion ownership across transport fragments. A smaller ready prefix must not recreate host observation, release or submission for every piece. Retain the governing proof until the actual condition, resource generation or producer changes, and combine compatible available work at the physical submission owner.

Distinguish capacity bounds, fill-to-publish thresholds and semantic dependency cuts. Audit retained bytes, occupancy, backpressure and eviction alongside each limit's invariant. Increase related host-policy capacities as one coherent pass when they constrain useful overlap or reuse, preserving real hardware, ordering and lifetime limits. Publish ready work at any occupancy. Size shared credits and downstream retention together, keeping live cache bytes, idle storage and outstanding device use separate.

Look for implicit capacity of one in shared mutable scratch, results or staging storage. A deep queue can still serialise around that singleton. Give independently live operations distinct slices from bounded pooled storage, share immutable executable products, and recycle only after actual last use. Preserve exact write, read and replay dependencies rather than removing their barriers.

When moving a host operation onto the GPU, carry both its physical storage and original logical guest mapping through native admission. Physical buffer access alone may be invisible to the CPU coherency owner. Verify that actual writers arm the corresponding guest guards and that real CPU observers acquire those exact producers.

Keep recording readiness, queue acceptance, physical completion, fault validation, CPU publication and guest-visible completion separate. GPU consumers should use device dependencies where valid. CPU observers need their actual producer made visible and complete. Native guest access must retain its coherency guard.

A cache-invalidation request can leave GPU-owned pages guarded when every actual CPU observer participates in canonical publication. Cover host SDK, SVC, I/O and media reads and partial stores as well as native faults. Admit the actual operands outside reentrant state and memory locks, retain completed side effects across waits, and preserve permission and first-fault precedence. Background consumers retain an explicit publication owner instead of borrowing an active guest context. Keep an eager path for a concrete unsupported observer or guard mechanism; do not infer coverage from native page guards alone.

For a small result with an already established CPU consumer, consider coalescing its required copy or release with the producer. Do not attach speculative host visibility or readback to every writer. Count actual observer bytes, direct mapped copies and staged readbacks separately; removing a queue trip does not make the producer finish sooner.

When a native guest store faults on a page with pending GPU results, compare its exact byte range with the pending ranges through the canonical backing. A disjoint store can proceed through a checked store path while the page stays guarded. Keep overlapping or unproven accesses on the coherency path. Compare publications and wait time per completed submission.

Capture dependencies when work seals. Later unrelated submissions must not widen an earlier receipt. Batch host calls while preserving each producer's completion and failure boundary.

Release broad ownership at completed transaction boundaries. Retain runnable continuations and resweep them immediately. Poll owned pending CPU publications against their original submitted receipts while other work is runnable, and commit ready publications fairly. A blocking branch before the runnable check can defeat the release.

Before fusing recordings, count logical sources, sources still eligible for
linking, physical programs and retained replays at the issue cut. Eager physical
recording can remove most inputs from grouping. Retain sealed source bodies and
their original owners until ordered issue can form useful groups. Preserve
existing reusable encodings, actual observation cuts and completion boundaries.
Moving the same small recordings to another thread does not remove their cost.

Keep each timestamp-bearing source occurrence's local query allocation through
reset, recording, resolve, replacement and retirement, including repeated use of
one source. Grouping must not make one body's local indices address another
body's slots. Validate fewer physical recordings and lower recording service
cost while preserving fault verdicts and physical ownership.

Batch report conversions and reductions at the existing observation or physical completion cut. Each batch retains original timestamp and precise-count query leases, exact destinations, reset order and cumulative state. Bound its command payload and split without reordering semantic steps. Coalesce query copies only across consecutive issued slots and matching physical offsets. Count helper dispatches, query copies and rendering breaks separately. Fewer helpers do not establish fewer observation cuts or lower shader execution time.

Separate logical eviction from actual physical retirement. A gap between logical and physical accounting does not prove pending destruction will free memory: live presentation or other owners may hold it. Recheck real headroom and track retirement through the last consumer before waiting for reclaimed capacity.

Tie staging, descriptors, present sources and deferred releases to their last physical consumer. Cache eviction and return of a renderer loan do not retire device use. Skipping an unchanged upload needs both exact content-version identity and a safely retired destination slot. Requested draws still execute.

Check the predicted mechanism on the exercised route: fewer transferred bytes, narrower hazards, earlier enqueue or earlier producer-specific completion. Declared binding bytes, recorded copies, completed transfers and successful displays are different measurements. Measure descriptor construction, heap rebinding and device execution separately. Cumulative backing allocations are neither live memory nor transferred bytes.

