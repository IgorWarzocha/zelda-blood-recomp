# Keeping the RDNA 4 command processor supplied

## Retained execution

Let sealed commands carry an executable shape and effects plan. Bind current roots, argument records, resource versions and receipts at invocation. Validate these at the owner that knows what changed. Reusing a recorded body while redoing its entire admission and command preparation leaves the main supply dependency intact.

Keep ordinary Vulkan draw and dispatch commands where they already consume resident arguments. Use native multi-draw or device generation for runs with compatible pipeline, rendering state and bindings. Break at real hazard, predicate, query and observation cuts. Preserve original input versions and possible writers even when a native condition can suppress the body.

### Device-generated commands

Compare ordinary retained commands, native indirect and [EXT device-generated commands](https://docs.vulkan.org/spec/latest/chapters/device_generated_commands/generatedcommands.html) on the same eligible run. Keep the original ordered launches and leases. Count commands and records changed, driver work, preprocessing, device service and accepted completions.

On RADV, `radv_dgc.c` implements preprocessing with an internal compute dispatch. Inspect the Mesa reference in the [source map](../SOURCE-MAP.md) at the installed driver revision. Implicit execution adds ordering and cache work around it. Explicit preprocessing consumes the actual state command buffer outside rendering. Reuse requires the original state and input dependencies to match. A changed record can invalidate the containing [whole tape](../nvn/src/program/tapes/record.rs), so bound mutable regions separately from stable ones.

Qualify the enabled token classes and execution-set stages separately. A graphics generated-command capability does not imply pipeline switching for all graphics stages. Secondary command buffers can reduce CPU recording duplication while still requiring primary state preparation, lifetime tracking and driver execution overhead.

## Ordering and publication

Keep predicate inputs resident when the original bytes and action can be qualified. Let actual CPU decisions retain visibility and fault checks. Batch real report copies and reductions at the first overlapping consumer or other necessary boundary. Preserve query scope and use the original samples. See [exact event dependencies](exact-event-dependencies.md) for wait positions, prefix signals and CPU releases.

A not-yet-accepted dependency does not block earlier ready work. Publish that prefix, retain the exact releasing producer and let independent preparation continue. Issue, device completion, fault verification, CPU publication and actual display are separate milestones.

## Presentation and queue placement

Attribute a late present to source readiness, queue acceptance, the original producer and copy, or WSI. Measure the shared queue lock across native submits and present calls. A zero acquire timeout does not prove `vkQueuePresentKHR` is nonblocking. Swapchain present fences prove when resources can be recycled under the supported contract, not that an image was scanned out. Use [present timing](https://docs.vulkan.org/refpages/latest/refpages/source/VK_EXT_present_timing.html) only with the enabled feature, qualifying surface and clock comparison.

A ready producer stranded behind unrelated work may suit a [private device lane](rdna4-multi-engine-design.md). An empty queue caused by a late producer needs an earlier host handoff, and an occupied queue with costly shader service needs a device-side cut. Separate these cases with the [measurement guide](rdna4-measurement.md) before changing queue or display policy.
