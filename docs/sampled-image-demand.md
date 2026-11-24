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

## Matched Forest route

The `111158` run used the Rust-native guest product and the Vulkan NVN backend
with no old replay. It reached the Kokiri Forest Talk view and both host and
display child exited normally. The FSR Quality control `105620` used the same
guest library, profile, display and input route. At 75 to 104 seconds from the
first displayed guest frame, the control completed 68 intervals at 2.378 FPS
and the candidate 66 at 2.314 FPS. This is a workload qualification, not a
speedup or 60 FPS acceptance.

The loss-free trace acquired 603 exact historical inputs. Forty-one filled a
mapped seed on demand and all joined to completed graphics consumers. The
other 562 covered 117,385,216 bytes for which the candidate created no packed
input within the trace window. Those histories had not retired at the endpoint,
so the run did not measure their full lifetime or all pre-write copying.

The original 128 MiB live history cap refused 4,276 additional requests
covering 1,593,554,944 bytes. Those are requested extents and may overlap.
The peak cgroup usage was 13.76 GB against a 22.66 GB high limit, with no high
or OOM events. The follow-up sizes the worst-case live history budget up to
2 GiB under measured host and cgroup headroom. A separate bound governs
permanent write-watch promotion. Its trace reports admission charge, unique
promoted pages and actual pre-write copied bytes separately.

The shared `112638` Forest gate ran `4612bf2f` with the expanded history,
packed texture producer and non-texture read proofs. It loaded host
`c1dd1222` and the `8930b617` Rust guest with the 24 MiB hot text region
active. Vulkan NVN recorded and issued the work with no old replay.
The same Kokiri Forest Talk view rendered and both children exited normally.

The loss-free trace recorded 5,137 historical inputs. Of these, 940 filled
mapped inputs totalling 496,655,744 bytes and joined to actual graphics
completion. The remaining 4,197 covered 1,303,087,744 bytes and created no
packed input during the trace. At the last sampled history endpoint,
1,175,301,248 bytes were still unmaterialised. The broker had copied
143,360 physical pre-write bytes since startup, so the work did not move into
page preservation on this route. These are trace-window extents, not lifetime
or per-frame savings. A different incarnation can cover the same backing.

Live worst-case charge peaked at 1,341,298,688 sampled bytes. Permanent
promotion reached 1,653,403,648 bytes at that endpoint. No history admission
hit its budget. Four requests covering 94,976 bytes kept the source or
promotion fallback. The cgroup peaked at 13.24 GB against the same 22.66 GB
high limit, with no high, max or OOM events.

The late Forest interval completed 69 displays in 28.620 seconds, or
2.411 FPS. The shared runtime and guest text changed together, so this does
not isolate a frame-rate effect from sampled demand.
