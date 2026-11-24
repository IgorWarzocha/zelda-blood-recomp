# Recorder ownership through resource callbacks

Independent SDK command buffers already had separate mutable recorder owners.
Several remaining callbacks still acquired `GuestDevice` before waiting for a
recorder or the shared registry. That wait held the same owner used by native
issue, resource publication and other command buffers.

## Callback ownership

| Callback class | Current path |
| --- | --- |
| Recording mode, compute overlap/workload priority and supported conservative raster zero settings | Validate and append under the original recorder only. Engine sealing, command charges and refill callbacks keep their existing order. |
| Program and texture/sampler pool bindings | Select the original immutable Program or descriptor directory under a short device loan. Release it before waiting for the exact recorder, then apply to its current context. |
| Command memory and shader scratch declarations | Retain the original range verdict and logical capacity, then release the device before recorder admission. These declarations grant no physical guest byte ownership. |
| Texture targets, shading-rate images, copies, native transfers, reports, syncs and event recording | Use shared admission for the device and exact recorder. The callback performs its original reads, resource checks and native encoding only after both owners are held. |
| Command buffer initialization | Use the same shared admission for the device and registry. Duplicate registration, current device validation and ABI publication remain one original transaction. |

Native recorder classification is selected by the existing generated callback
route. The ordinary command/queue route no longer re-enters the old broad-owner
recorder path.

## Shared admission helper

`with_native_owner` acquires `GuestDevice` and tries the original recorder or
registry. When that exact owner is busy, the helper releases `GuestDevice` and
waits on the busy owner through the existing vCPU release mechanism. It then
retries owner admission.

The supplied callback is an owned `FnOnce`. It is consumed only after both
owners are available. A failed admission has performed no callback byte read,
command charge, native encoding, ABI write or guest mutation. The helper never
replays a partially executed callback or holds `GuestDevice` across the other
owner's wait. Existing host-owner scopes still release every SDK guard before
restoring guest execution.

The selected recorder Arc survives this handoff. A concurrent finalization
tombstones that original incarnation. The callback observes that tombstone
instead of looking up a replacement at the same guest address.

## Resource and fault boundaries

Immutable binding capture retains the selected Program or descriptor directory,
not its numeric SDK address. Actual source analysis nomination stays at binding
application. Current descriptor book, mapping and native resource qualification
remain with later ordered consumers.

Capture stores an invalid resource verdict instead of returning it early. The
original recorder tombstone, live recording requirement, scalar settling and
refill validation still run in their original order before that verdict is
observed. Scratch declarations check a live recording before their range error.
Command-memory declarations retain the original pool-free measurement path and
logical SDK minimum.

Event mode and backing selection originally precede recorder lookup. They are
selected once at that boundary and retained through owner waits. Callback refill
still returns through the ordinary guest callback and starts a new SDK attempt
with its original retry bound.

Finalization, child handle selection, control-slot revocation and sealed-list
publication retain their existing recorder/book transactions. Submitted Arcs
continue to outlive public handle removal, and large retired owners are released
outside the shared registry.

## Coverage and validation

This extends the source mechanism for Echora recorder independence to the
remaining resource-dependent callback route and registry contention. It also
removes a producer obstruction relevant to independent preparation and the
Fritchii capacity checklist. It introduces no worker cohort or extra queue.

`cargo check -p host --locked` passes with Rust 1.100.0 and the actual Vulkan
shader build dependencies. Changed Rust files pass formatting and diff checks,
and each touched handwritten module remains below 500 lines. No game, desktop
or synthetic input was run.

Real concurrent recording, finalization races, registry pressure and the effect
on issue gaps still require the original workload. Existing recorder owner
counters distinguish local calls from native calls and retain actual wait
counts. Source ownership changes alone do not establish a frame-rate result.
