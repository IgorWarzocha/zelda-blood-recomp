# Fritchii and Direct NVN transfer checklist

Use the [Fritchii](https://github.com/Frizti/Fritchii/pull/75) and [OoT Direct NVN](https://github.com/zortos293/Lichii/pull/2369) implementations as read-only references. Do not copy skipped draws, previous-frame present or fog workarounds as substitutes for original effects. Work alongside the [Echora checklist](echora-transfer-checklist.md) with one owner and shared workload check per overlapping subsystem. Close a row only when representative evidence covers its scope. Keep the next action here and the measurements with the capture.

## GPU supply and queue progress

- [ ] **Blocked queue to actual producer.** Join the original Forest wait word, value and backing to the releasing SET, its ready prefix, device acceptance and consumer resume. Start with the Q2 to Q1 route and resolve the actual host queue identities. Remove delay on the actual releasing path. References: [shared-queue deadlock](https://github.com/zortos293/Lichii/commit/43e3b56474), [per-producer signals](https://github.com/zortos293/Lichii/commit/8203a1e1b4), [semaphore drains](https://github.com/zortos293/Lichii/pull/231).
- [ ] **Capacity needed by the producer.** Exercise [protected queue heads and credits](ordered-command-capacity.md) with a blocked consumer and a ready producer. Check recorder locks, preparation, upload backing and slot reuse against actual retirement. Reference: [submission slots](https://github.com/zortos293/Lichii/commit/64db019ece).
- [ ] **Exact event identity and publication.** Qualify [exact event dependencies](exact-event-dependencies.md) for original SET and ADD, remaps, fault verdicts and wraparound comparisons. Preserve a CPU ADD exactly once across publication. References: [producer signals](https://github.com/zortos293/Lichii/commit/8203a1e1b4), [CPU ADD](https://github.com/zortos293/Lichii/commit/3c7e0e820b).
- [ ] **Readback at the true producer.** Select the first actual safe release or readback for observed bytes. Recheck concurrent stores, exact authority, fault verdict and visibility. Check settled Forest and producer classes beyond report points. References: [early downloads](https://github.com/zortos293/Lichii/commit/783a9a3409), [dependency chain](https://github.com/zortos293/Lichii/pull/805).
- [ ] **Present admission and image reuse.** Join guest admission, ready prefix, accepted present copy and genuine display. Overlap useful work only with live image and input versions. Reference: [Direct NVN present](https://github.com/zortos293/Lichii/commit/1e5c36152d).
- [ ] **Batch ready submissions.** Count driver calls, command buffers, release latency and completed work. Put compatible work together without delaying an earlier ready prefix or moving an observation past its consumer. Reference: [fence batching](https://github.com/zortos293/Lichii/pull/805).

## Guest execution

- [ ] **Host Zstd only if reached work warrants it.** Measure remaining real decode after the continuation cut. Use the [original-call capture contract](zstd-original-call-capture.md) to preserve dictionary, entropy history, checksum, error and consumption semantics. Unsupported inputs must decline before any effect. Reference: [streamed blocks](https://github.com/zortos293/Lichii/commit/4e3142e4f9).
- [x] **Zstd sequence continuation.** Keep all 13 entries to the original sequence core at `main+0xF02E0` addressable while retaining the live admission, preemption, fault and side-exit rules. Reference: [host Zstd proposal](https://github.com/zortos293/Lichii/pull/869).

## Resources and shaders

The [rendering coverage map](rendering-checklist-coverage.md) identifies implemented
global-read, sampler, wave-size, fog and mesh mechanisms and the remaining
original-producer joins needed for desktop acceptance.

- [ ] **Scope global buffer reads.** Extend [proved address enclosures](retained-input-projections.md#global-buffer-read-enclosures) beyond the qualified read classes. Keep mutable pointer paths and unknown bounds conservative, and keep live selectors on the device.
- [ ] **Demand-scoped sampled inputs.** Check catalogue work and full-lifetime costs. Keep the [ordered CPU generation](sampled-image-demand.md) and original physical consumer independent of unused alternatives.
- [ ] **Imported objects and RADV submission cost.** Join live directory imports to actual enqueue and kernel cost. Pack compatible immutable directories only if object count is material. Preserve original offsets, backing and leases. Reference: [packed imports](https://github.com/zortos293/Lichii/commit/5f373ea44e).
- [ ] **Physical retirement without unrelated waits.** Follow pool, image, buffer, descriptor and staging retirement to the real last consumer. Preserve mappings and leases through finalisation, remap and allocation failure. Reference: [deferred pool release](https://github.com/zortos293/Lichii/commit/8585dd59e9).
- [ ] **Compute wave size and reached work.** Join slow Forest compute to installed pipeline, enabled features and selected subgroup. Verify guest 32-wide semantics or a proved equivalent. Reference: [compute pipeline policy](https://github.com/zortos293/Lichii/commit/beeb8ba669).
- [ ] **Pipeline preparation and identity.** Trace cold and warm misses, live driver calls and ordered waits. Keep original demand and stage/layout compatibility when using [first-needed pipeline ownership](startup-pipeline-demand.md) or stage libraries. Heap remapping, subgroup pinning and stage libraries consume the module's original admission facts. Sealed draws with provable selectors or already typed descriptor-book rows can lead their exact fragment flight. Verify used lead on cold area entry and join remaining shader and driver waits. References: [compute preparation](https://github.com/zortos293/Lichii/commit/20e2536db2), [fragment library](https://github.com/zortos293/Lichii/commit/907d42b0e8).
- [ ] **Fog and mutable submission inputs.** Trace the original CPU mutator of the 192-byte binding through guest queue admission, refill, sky and fog. Lend bytes or the exact device dependency at the original cut. Never assume a zero range means an erroneous clear. Reference: [fog workaround](https://github.com/zortos293/Lichii/commit/aa1ca4a6fc).
- [ ] **Mesh and depth consistency.** Join original culling inputs and counts to depth and colour. Compare installed positions and actual operand lineage before changing mesh execution. Reference: [fern mesh fix](https://github.com/zortos293/Lichii/commit/e9e66399b2).
- [x] **Changed pages to affected images.** Exact changed physical ranges nominate intersecting image incarnations without a full catalogue scan. Preserve sparse holes and aliases. Reference: [indexed invalidation](https://github.com/zortos293/Lichii/commit/e2c714a1cb).

## Acceptance

- [ ] **Whole game.** Qualify the assembled batch on the native Vulkan path. Join accepted work, physical completions and displayed progress. Require full-speed 60 FPS movies and playable, recognisable 60 FPS Forest with correct audio, pacing and responsive input on Igor's desktop.
