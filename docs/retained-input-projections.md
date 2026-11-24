# Retained input projections

## Boundary

The Forest supply path used to repeat a CPU projection after native preparation.
`Source` already retained the exact native `Mapping` owners, but host coherency
walked the current SDK pool directory and its virtual pages for every new
programme. Image installation or mapping changes could also rebuild the buffer
part of a host plan even when its native source was unchanged.

A physical pool registration now records its immutable SDK incarnation and
optional canonical CPU base. Source sealing composes those facts with the
original admitted mappings and canonical read/write footprint. Adjacent rows
coalesce only when their pool, caller and CPU offsets, and access roles agree.
The source retains the resulting rows. Missing sparse mappings remain absent.

Host issue first runs the existing native mapping-currentness validation. An
unchanged mapping revision requires no mapping walk. It then joins each
projected pool incarnation once and retains the checked buffer inputs and
diagnostic provenance under the source identity. Image-plan replacement lends
this buffer owner. An unchanged complete plan lends all of its original rows.

The CPU source observation still occurs in original programme order under
`SharedSpace`. Native write epochs, exact canonical mutation history, pending
GPU writers, image authority, conditions, guards and accepted receipts retain
their independent checks. The projection supplies no bytes or completion proof.

## Image storage receipts

Each registered image storage owner has a resource-free validity cell. Alias
effects, material compositions and host plans retain that original receipt.
An empty sparse projection retains it too, so a later map into a hole cannot
reuse an old absence. Compositions borrow child receipts and deduplicate
identical direct children without copying geometry or subscribing another
callback at every consumer.

The existing size-bucketed virtual interval index nominates storage owners
overlapping a map mutation. Its exact end check preserves disjoint intervals.
The original metadata writer revokes those receipts before the native mutation.
A replacement that removes an old mapping and then fails to install its new
mapping cannot leave the old receipt valid. A failed attempt can discard
optional reuse without granting new authority. An identical already-mapped
page remains the existing no-op.

The owner retains its new local mapping generation. Alias backing, converted
publication geometry and scene storage identity use this generation instead
of the global map revision. Existing unsupported resident-image remaps keep
their fault path when the original physical interpretation changes.

A global map or registry-owner generation remains a cheap change detector.
Installation and retirement publish the same original owner generation under
the registry guard. Retirement advances it even when a virtual pool has no
pages and a sparse product has no geometry rows to evict. Its next loan checks
the revoked receipt and reaches the original retired-pool fault.

When a generation changes, a complete product checks its retained receipts and
updates its checked generation. A surviving receipt lends the same product. A
revoked receipt reopens that product. Missing image owners keep their existing
registry-generation retry, since an unrelated installation does not prove which
missing owner was created.

## Revocation and lifetime

| Transition | Owner action | Consumer behaviour |
| --- | --- | --- |
| Disjoint map change | Original interval index leaves unrelated image receipts valid | Requalify retained receipt once and lend existing rows |
| Overlapping unmap or replacement | Revoke affected receipt before native mutation | Reopen changed geometry, retaining the source buffer plan |
| Filling a sparse hole | Revoke the receipt for the complete storage interval | Reconstruct current positive and negative coverage |
| Same-address pool replacement | Retire original native registration and pool incarnation | Native currentness or exact SDK incarnation rejects stale source |
| Same-surface registry replacement | Revoke old storage receipt before replacing owner/index membership | Complete products requalify on installation-generation change |
| Weak image owner expires | Existing prune removes membership and revokes its receipt | No old storage interpretation can become reusable |
| Physical pool retirement | Existing resource nomination revokes matching plans/effects before storage removal | Admitted consumers retain their original physical leases |
| Empty virtual-pool retirement | Publish the original registry-owner generation after revoking the storage receipt | Reopen sparse products and preserve the original retired-pool fault |
| CPU or GPU writes | Original byte and producer ledgers change | Projection remains geometry only and cannot suppress observation |

Validity cells and their compositions contain no pool, surface, allocation,
command or completion owner. The original source, active operation and
submission retain physical storage through their existing leases. Source-plan
nominations remain weak and use the existing admission-time pruning. Effect
composition allocations count against the existing metadata charge, while
shared children belong to their original owner.

A Vulkan device address can overlap another buffer's address range. The
projection therefore comes from the original admitted `Mapping` and its
`Buffer` registration, never an address-only search for a Vulkan buffer.
See the [Vulkan buffer-device-address contract](https://docs.vulkan.org/refpages/latest/refpages/source/vkGetBufferDeviceAddress.html).

## Evidence and qualification

The accepted `20261123T225925.684435Z-performance` capture identified source
capture and CPU alias-plan construction on the graphics issuer. Its joined
frame 3600 took 244.24 ms from admission to the accepted present copy. The
`nvn_issue` scopes contained 187.91 ms, including 86.25 ms of nested
`nvn_issue_aliases`. These are overlapping wall scopes, not additive CPU service.
The capture contains dropped records, so only retained positive joins support
attribution.

The accepted `20261124T021716.569397Z-performance` capture also retains the
issuer chain `effect_rows -> material -> alias_points -> Plans::select ->
plan_issue_input -> qualify_gpu_gated_draw`. In its configured 30-second causal
interval, the CPU sample contains 2,583 issuer samples. `Plans::select` is the
leaf in 40 samples, and `alias_points` appears in 54 retained stacks. These
counts overlap and are not invocation counts or measured service time. The
causal trace dropped 275,142 records, so it cannot establish missing edges.

`nvn_input_plan` reports actual plan requests, complete loans, builds, native
projection rows, original mapping fragments and retained buffer loans.
`nvn_alias_geometry` also reports material/effect storage loans across broad
generation changes. Those counters establish the reached mechanism, not frame
rate or physical transfer savings.

The scoped host check passed at source revision `d6d2ca5d` with installed
Cargo/Rust 1.100.0 and an isolated target. The native and host artifact receipts
identify this worktree's actual source paths. Before/after source hashes match.
All touched handwritten files remain below 500 lines.

The integrator owns the assembled release and real Forest gates. This pass
records progress under retained mapping/effects, precise invalidation,
GPU-written inputs, independent preparation and actual device supply. It does
not close their wider scopes or claim the final 60 FPS target.
