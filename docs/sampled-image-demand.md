# Sampled image demand and the original byte cut

An unresolved sampled handle can keep thousands of compatible texture rows
available to a native shader. The shader still loads the guest handle.
Compatibility with its declaration does not mean it samples every row.

The ordered material selector accepts immutable driver words and supported
uniform loads. At issue it evaluates the load against the current ordered raw
producer, including accepted GPU fills and copies whose bytes are known. A
writer inside the operation, an unproved GPU result, or an incomplete selector
keeps the full original binding and shader fault path. No GPU readback is
introduced to narrow a material.

Before native linking, required rows keep the ordinary packed input capture.
Optional rows with one readable, unguarded CPU-backed mapping can keep
the pre-write generation at that same ordered cut. Native write faults and
checked host writes preserve modified pages before mutation. An image still
uncopied when its slot is selected fills its final mapped upload directly from
that generation, or uses the RAM route if placement is unavailable. Previously
installed surfaces and reusable packed products remain eligible. Guarded,
pinned, unwatchable and over-budget sources retain the original acquisition
path. The alias plane still qualifies current producers, and the native view
and transfer storage keep their existing physical completion lifetimes.

Size live history admission against host and cgroup headroom. Permanent write-watch promotion has a separate bound. Distinguish admitted history extents, promoted pages, actual pre-write copies, packed fills and completed consumers.

## Writer geometry at selector admission

Each original alias point retains a lazy index of its possible image writers.
A conditional body's original point collection retains the corresponding
complete-body index. Both use the same `ImageWriters` helper. The index borrows
each distinct original `AliasGeometry` once. It keeps sorted bounds and prefix
maximum ends to nominate intersecting geometries, then checks their exact
texel runs. It never expands or copies every tiled run into another union.

Selector words no longer rescan all image accesses or all body points. The
normal path builds its index only if a selector actually needs it. Image-plan
replacement drops the old index through the existing mapping and storage
receipts. An unrelated registry revision can lend the original current plan.
There is no separate address history or global cache.

Raw registration remains current at the ordered issue boundary. `RawWriters`
canonicalises the already-qualified raw writes once per operation, or once for
the complete conditional body. Each selector performs an interval query against
those exact ranges. Empty and single-range footprints remain ordinary cases.

These indexes answer only whether a possible writer can overwrite a four-byte
selector. They cannot supply its value, claim visibility, approve a descriptor
or report completion. The existing ordered word producer still supplies each
value. A body writer still rejects a pre-body value even when the gate may
skip that writer. Failed selection keeps the original full binding and fault
path. Writer-interpretation validation remains independently owned.

Sources: [writer indexes](../host/src/graphics/guest_memory/residency/aliases/writer_ranges.rs),
[original points](../host/src/graphics/guest_memory/residency/aliases/points.rs),
[selector admission](../host/src/graphics/guest_memory/residency/aliases/selection.rs).
