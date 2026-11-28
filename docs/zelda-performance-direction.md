# Build a runtime that can keep RDNA 4 fed

Keep ready guest work moving to the device while retaining the original guest order, first faults, visibility and physical lifetimes. Spend bounded memory and concurrency where they remove a dependency on the critical path.

## Capture once and issue ready prefixes

The sealed guest operation owns reusable execution, effects and binding shape. Each invocation owns current inputs, arguments, resource versions, producer receipts and retirement leases. Capture mutable inputs at their original cut. Prepare independent work ahead of ordered acceptance. Publish the earliest ready prefix as soon as it can issue, and batch what is already ready. No frame-wide join or minimum batch size.

Give a pending consumer a continuation keyed to its real producer. Keep CPU work on bounded CPU workers. Use readiness notifications only when another owner can actually make progress. A blocking wait hidden in a future still holds that dependency. Background compilation must not take admission away from the producer the guest is waiting for.

Use [ordinary indirect commands](https://docs.vulkan.org/spec/latest/chapters/drawing.html) for stable resident arguments. Compare device-generated commands on the same eligible operations. On RADV, preprocessing is compute work, not free command transport. Measure changed records, preprocessing, driver work and completed device service. Qualify token types and execution-set stages separately and isolate changing token streams from stable commands.

## Schedule resources around real consumers

Keep independent conversion, upload and presentation versions alive within the shared budget. Use narrow dependencies on a single queue or on multiple engines under the same proof model. Prefer direct output or a resident replica where format, coverage and alias authority qualify. Stage, prefetch or duplicate when that enables useful overlap. Count the actual copies and service as well as earlier completion.

Each queue owns its timeline. Join a private producer to the first consuming stage with its exact semaphore value. For exclusive resources crossing families, use matching release and acquire barriers at the affected ranges or subresources. Compare ready time, first-consumer start and the critical graphics tail against the same-queue route. Earlier private completion is not a win if it merely displaces the wait or competes for bandwidth and delays the draw.

Use native graphics and compute commands for eligible work. Device generation pays for itself only where it removes real recording or operand transport. Compile for the executing hardware without moving mutable reads, faults or guest participation rules.

## Verify the full dependency

Follow work from the late guest producer through its original signal or receipt, ready prefix, queue acceptance, device execution and genuine display. Distinguish supply gaps from occupied queues, active shader service and presentation delay. Report removed work and displayed results separately. Validate the assembled path on the selected native backend without a legacy replay masking it.

For a late present, distinguish source readiness, accepted copy and WSI. Measure shared queue lock time across submit and present calls. A zero acquire timeout does not make `vkQueuePresentKHR` nonblocking. A present fence proves a retirement boundary, not scanout.

## Design references

- [Exact producer, event and CPU visibility boundaries](exact-event-dependencies.md)
- [Image representation, placement and transfers](rdna4-image-dataflow.md)
- [Shader and packet preparation owners](../host/src/graphics/guest_shaders/AGENTS.md)
- [GPU measurement](rdna4-measurement.md) and [original graphics input lineage](graphics-input-lineage.md)
