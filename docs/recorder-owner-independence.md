# Recorder ownership through resource callbacks

Each SDK command buffer owns its mutable recorder. A callback that also needs
`GuestDevice` must not hold it while waiting for the recorder or shared registry.

## Callback ownership

| Callback class | Current path |
| --- | --- |
| Recording mode, compute overlap/workload priority and supported conservative raster zero settings | Validate and append under the original recorder only. Engine sealing, command charges and refill callbacks keep their existing order. |
| Program and texture/sampler pool bindings | Select the original immutable Program or descriptor directory under a short device loan. Release it before waiting for the exact recorder, then apply to its current context. |
| Command memory and shader scratch declarations | Retain the original range verdict and logical capacity, then release the device before recorder admission. These declarations grant no physical guest byte ownership. |
| Texture targets, shading-rate images, copies, native transfers, reports, syncs and event recording | Use shared admission for the device and exact recorder. The callback performs its original reads, resource checks and native encoding only after both owners are held. |
| Command buffer initialization | Use the same shared admission for the device and registry. Duplicate registration, current device validation and ABI publication remain one original transaction. |

The generated callback route selects native recorder classification.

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

The selected recorder Arc survives this handoff. A concurrent finalisation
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

Finalisation, child handle selection, control-slot revocation and sealed-list
publication retain their existing recorder/book transactions. Submitted Arcs
continue to outlive public handle removal, and large retired owners are released
outside the shared registry.

Recorder counters distinguish local and native callback calls and count
actual waits. Join those waits to the releasing owner before attributing a
native issue gap to recorder or registry contention.
