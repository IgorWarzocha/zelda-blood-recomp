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
Optional rows with one readable, unguarded CPU-backed mapping can instead keep
the pre-write generation at that same ordered cut. Native write faults and
checked host writes preserve modified pages before mutation. An image still
uncopied when its slot is selected fills its final mapped upload directly from
that generation, or uses the RAM route if placement is unavailable. Previously
installed surfaces and reusable packed products remain eligible. Guarded,
pinned, unwatchable and over-budget sources retain the original acquisition
path. The alias plane still qualifies current producers, and the native view
and transfer storage keep their existing physical completion lifetimes.

In the original `001757` Forest capture, 19,456 traced ordered materials resolved
with no full-catalogue fallback among those events. They selected 51,876 of the
122,378,068 logically deferred row visits. These counts include cache loans
and repeated uses. Neither they nor catalogue size measure unique input bytes,
CPU copies or device transfers.
