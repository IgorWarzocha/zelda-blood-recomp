# Build a runtime that can keep RDNA 4 fed

At roughly 2 FPS in the measured forest runs, saving a little time inside the current path will not get us to 60. The research points to two coupled architecture problems: it costs too much to turn guest work into ready native work, and too many producers and consumers meet at the same ordered owner. Change both. Use the existing measurements to choose real workload slices and compare the new architecture, not to require permission for every dependent edit.

## Spend bandwidth to buy throughput

Make sustained execution of real guest work the first hardware objective. The forest misses its frame budget by a wide margin, with roughly 3% median memory activity in the retained normal comparison and long idle gaps in separate rendering captures. Stop treating fewer copies or lower residency as the lead objective. Build a bandwidth-forward path: keep multiple independent resource versions, conversion slots and ready command prefixes live. Prefetch, duplicate or stage hot data where that lets real consumers run earlier. Preserve the exact guest ordering and first-fault boundaries, and advance independent resource work rather than queuing stale input frames.

Raise in-flight capacity across producer, queue and storage owners together. Batch submissions from ready work without a fill threshold. Keep the original scratch-to-image copy initially wherever it makes the new producer lane easier to exercise. Remove it when it limits that lane or an equally independent direct output is ready. Use device headroom and real completion to bound the extra storage. Compare against the current path at automatic clocks: useful work and displays per second, queue gaps, first-consumer latency, memory activity and frame tails. Do not stop at a busier GPU. If increasing concurrency stops advancing real work or harms the graphics tail, identify the first remaining dependency or contention and change that boundary.

## Replace the path from guest recording to native issue

Make the sealed guest operation own an immutable native execution and effects plan. Keep current shader inputs, resource versions, arguments and producer receipts separate. Material, publication, admission and recording should consume those products directly. A cache hit that rebuilds operation vectors, walks effects, repacks unchanged records or rechecks unchanged capabilities has not completed the migration.

Split the work into capture, independent preparation, ordered acceptance and physical retirement. Prepare immutable inputs ahead of demand. Lend admitted stable products across owners. Use a bounded ready scheduler with wakeable continuations for genuine pending dependencies, and leave CPU work on bounded CPU workers. Preserve the oldest blocked operation's exact pending reason. Later independent work can prepare without crossing its guest commit boundary. Publish immediately once the ordered prefix is ready. In the qualifying path, remove the superseded per-invocation construction and handoff, rather than wrapping it with another memo table.

Broaden the retained native tape to mixed draw, compute and indirect operations. Keep ordinary Vulkan dispatch and indirect draws inside it where they already consume the right operands. Use DGC to replace actual encoding or transport work where its tokens fit, not as an eligibility gate for retention. Make the choice at the level of a compatible region, including RADV preprocessing and cache cost.

## Give resource producers a device schedule

Design a second execution lane now. Use one compute queue for private, independently owned conversion and reconstruction work. In the same architecture pass, represent source/destination versions, queue ownership and the actual first consumer. Use the same proof model for narrow dependencies on the graphics queue. An independently ready conversion should not wait for a frame boundary, an unrelated owner, or a large enough batch. Keep independent slots alive until the actual consumers retire. Compare same-queue and compute-queue execution as backends of that scheduling model, without maintaining two unrelated admission paths.

Start with the image class that already has disjoint full-detile destinations. Replace scratch plus copy with qualified direct writes, and replace complete image-to-raw-to-image replica acquisition with a direct image copy when the byte and alias proof supports it. Move the related authority and publication owners with the path. Extend it to ASTC or other private converters when the same proof applies. Route a substantial representation-preserving copy stream to SDMA as a separate execution class once observed, not as a substitute for conversion.

Decouple host consumption with versioned presentation images. Spend memory on independently live versions or a cropped snapshot when it advances guest writers and reduces tail latency. Use the same reasoning for staging and speculative prefetch: extra physical work earns its place when it removes a dependency, preserves service under burst load or improves delivery. Measure both useful progress and its cost. Do not treat a lower byte count as the only acceptable outcome.

## Give the translator a hardware-shaped path

Run an integrated compiler pass across bank access, quad operations, texture sampling and control-flow live ranges. Stable facts belong in compilation and artifact identity, not repeated runtime branches. Recover class-wide hardware operations where admitted values and participation allow them. Preserve the full path for mutable or unresolved cases. The observed giant fragment binaries and constant-load waits justify tackling structure and lifetimes together rather than only shaving individual opcodes. Compare the exact installed products and executed variants, then measure the combined game path.

## Validate the architecture, not each brick

Develop compatible producer, scheduler and consumer changes in parallel. Build and run the integrated batch against a matched real workload, with the selected Vulkan backend and no legacy GPU fallback masking it. Use separate experiments for disputed design choices: whether moving a ready producer across queues advances consumption, whether direct output retains compression, whether an extra snapshot reduces frame tails, and whether a particular memory state changes device service. A counter that cannot identify the cause is a reason to improve that specific observation, not to stop implementing independently justified work.

Report work removed or overlap added per completed guest display, sustained useful memory execution, service and idle intervals, frame tails, input age and visual correctness. Keep legitimate guest order, alias authority, faults, physical retirement and CPU-visible completion. Reverse a mechanism when it breaks those invariants or moves equivalent work to another owner. Do not reject demonstrated work removal solely for a flat intermediate FPS run.

## Reading map

- [Hardware and existing evidence](rdna4-useful-gpu-work.md)
- [Command supply and retained execution](rdna4-command-supply.md)
- [Multi-engine dependency and retirement design](rdna4-multi-engine-design.md)
- [Image ownership and conversion](rdna4-image-dataflow.md)
- [Physical memory and dedicated engines](rdna4-residency-and-engines.md)
- [Native shader opportunities](rdna4-shader-opportunities.md)
- [Measurements and clock sensitivity](rdna4-measurement.md)
- [Rust engine and compiler patterns](zelda-rust-engine-patterns.md)
- [Compiler and stage publication design](zelda-compiler-pipeline-design.md)
- [Async ownership audit](zelda-rust-async-audit.md)
