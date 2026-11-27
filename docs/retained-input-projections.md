# Retained input projections

## Sealed local register owners

A sealed command plan retains each ordinary launch's original sparse `Context`.
Only nested immutable locals compose at plan compilation, using the existing
copy-on-write register tables and explicit write masks. Each supported invocation
reads the selected slot directly from that local or its current incoming queue
state. Graphics fields use the same two owners. No per-draw context merge, owner
vector, slot-selector compiler or dense selector page is retained.

The original register composition removes overwritten deferred symbols. The
first `Inputs` step for each immutable local still reports unresolved live
symbols at its original guest position. Incoming slots remain fresh invocation
operands. State-only children retain their original outgoing checks and lifetime.
Buffer reuse holds weak original binding/table identities plus the consumed local
write mask; those identities prove binding values, never guest-byte authority.

## Native stage operands

The compiler and host share one source-owned byte layout for private C0, C2 and
C17 values. Fixed accesses address compact ranges directly within the stage
operand image. Indexed accesses retain dense ranges in that image and the
original executed bounds and fault checks. C1 remains immutable source storage.
Guest uniform buffers, including geometry C17, retain their admitted mappings.

The host selects the original local and inherited register tables. The source
plan records which table, launch word or literal supplies each section. A
changed table owner compares only the section's consumed words. Allocate a new
section on the first changed word and reuse the matched prefix; a coarse owner
miss with unchanged words keeps the existing section and image. Arbitrary CPU
selectors and unaligned byte overlays use the same logical layout without
constructing another private bank.

The image owns its header and operand sections. The native consumer chooses its
physical placement. Explicit generated commands publish directly into their
exclusive shader-data storage, with dense pointers relocated to that final
address. Ordinary commands lazily obtain one retained placement. Both storage
owners write contiguous changed words and retain their backing through physical
completion. An identical image keeps its identity across packet rebuilds so an
ordinary command can reuse its baked address.

GPU-written launch values use fresh writable placements and preserve their
original copy dependencies. Scene forks patch the same compiled offsets. The
existing bounded dispatch capture retains a full logical C0 observer inside the
image when configured. Physical artifacts use ABI 2 while address-free request
identities stay compatible with the observed request inventory.

Retaining an original register table can make a later setter copy that table.
This displaced cost and useful Forest throughput still require the matched
desktop comparison. Build success does not establish runtime acceptance.

Sources: [compiler layout](../ampere-spirv/src/interface/operands.rs),
[selected operands](../host/src/graphics/guest_shaders/banks/program/operands.rs),
[native image](../nvn/src/operands.rs).

## Boundary

A physical pool registration records its immutable SDK incarnation and
optional canonical CPU base. Source sealing composes those facts with the
original admitted mappings and canonical read/write footprint. Adjacent rows
coalesce only when their pool, caller and CPU offsets, and access roles agree.
The source retains the resulting rows. Missing sparse mappings remain absent.

Host issue first runs the existing native mapping-currentness validation. An
unchanged mapping revision requires no mapping walk. It then joins each
projected pool incarnation once and retains the checked buffer inputs and
diagnostic provenance under the source identity. Image-plan replacement lends
this buffer owner. An unchanged complete plan lends all of its original rows.

Ordered alias issue borrows each source point's original physical rows and
selected material groups. Current guest registration filtering stays at the
consumer. Immutable point/body writer indexes use the complete source footprint:
extra writers can refuse an optional selector loan but cannot grant byte
authority. The alias plan retains ordinals and writer ranges, while the source
keeps the original physical leases. Refs #354.

The CPU source observation still occurs in original programme order under
`SharedSpace`. Native write epochs, exact canonical mutation history, pending
GPU writers, image authority, conditions, guards and accepted receipts retain
their independent checks. The projection supplies no bytes or completion proof.

## Image storage receipts

Each registered image storage owner has a resource-free validity cell. Alias
effects, original material loans and host plans retain that original receipt.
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
publication geometry and scene storage identity use that generation. Existing
unsupported resident-image remaps keep their fault path when the original
physical interpretation changes.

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

## Shader window mapping loans

A stage invocation still captures its current shader input windows and access
flags. Its `StageSite` owns a resident publication, which separately retains
mapping geometry and publishes the current address directory.

The original native `Mapping` retains its map-owner identity and insertion
ordinal. A `BindingSpan` lends complete affine geometry from one row or an
original adjacent run. The single-row representation still retains only that
row. A run retains every original mapping even when the current requested
range narrows to fewer bytes. Positive pieces from sparse coverage lend the
same geometry. Later contained windows avoid native map-tree coverage lookup
and exact-range admission/hash reconstruction.

The stage keeps a sorted index of the spans used by its current completed
window product. Prefix maximum ends select a containing span without scanning
overlapping candidates. Only the selected span requalifies its original
owners. Refused owners leave the index before trying another candidate.
There is no preliminary currentness walk over unrelated spans.
The stage does not retain a history of requested addresses
or a second global map. Current ranges and access flags still produce fresh
exact physical uses and directory rows. Unchanged complete window products
keep their existing separate loan.

Requests crossing holes or unrelated physical spans still use the original
exact coverage owner. Its original mappings and vacancy receipts remain
intact. Positive geometry never proves a missing interval is vacant. Sparse
coverage retains its positive span projections once rather than reconstructing
those owners on every exact-range loan.

## Qualification and lifetime

A projection requires the same original native map owner and device context,
every original insertion no later than the consumer's admitted cut, and live
original mapping incarnations. A run retains its maximum insertion ordinal
once. The current nonempty requested interval must fit the original affine
extent without overflow. Its physical offset comes from that backing span.
Unrelated later mappings do not force another coverage lookup.

Unmapping revokes the original row before publishing replacement progress.
Replacement at the same address cannot revive it. A refused loan follows the
existing exact coverage path, with its original holes and errors. Private,
prepared and read-only physical products cannot create a `BindingSpan`.
Existing guest mapping permissions are preserved.

This loan supplies geometry only. CPU observations, actual bytes, pending GPU
writers, aliases, descriptor scopes, pointer witnesses and physical completion
keep their existing authorities. Each invocation joins current component loans
in its `StagePacket`. Overlapping logical windows keep the same
precedence sweep and access union; disjoint windows retain their exact order.

Each packet's `PhysicalSlice` retains its original mapping and buffer through
the normal physical consumer. Replacing the stage's row retention does not
release those active leases. Failed or unretained publication drops the
candidate row set. Physical backing remains charged to its original owner.

## Global buffer read enclosures

Global read analysis retains the original pointer candidates. A complete address enclosure may bound a private driver pointer's unsigned addend even when the scalar expression or live uniform value is unknown. Ordered capture intersects a complete read enclosure with the original declared ranges. The resulting windows feed native mapping, buffer hazards, alias and CPU seed owners.

The shader still loads selectors at their original instructions and checks each reached address and width. Mutable pointer hops, unknown origins, arithmetic overflow and unproved writes retain conservative admission.

### Full-width scaled addresses

`IMAD.WIDE` with an unsigned constant multiplier retains the original pointer,
the scalar operand and the multiplier. The multiplier lives outside the U32
scalar expression: multiplying in that expression would discard the product's
high word. Constant-bank 64-bit addends now enter the same provenance owner as
register-pair addends. Source guards and CFG joins still decide whether both
pointer halves belong to the same producer.

The shared displacement evaluator multiplies the operand bounds and adds the
signed instruction displacement using checked full-width arithmetic. A lost
scalar value can retain its complete unsigned domain without being read on
the CPU. Signed variable products, two variable multiplicands, unsupported
modifier/carry forms and overflow keep the existing fallback. Pointer-table
hops still require an exact address; an enclosure is never an exact pointer.

The same evaluator supplies an exact queued image selector when all of its
scalar words have original authority. It cannot accidentally apply 32-bit
wrap to an address that range admission treated as wide. Scalar term storage
retains coefficients through clone-on-write CFG rebinding and charges the
actual shared term allocation.

### Geometry invalidation

The immutable stage program retains a bank mask from its original global
pointer origins and scalar program dependencies. The scalar program's compiled
word directory includes both arms of conditional expressions. This is a
conservative dependency set; it carries no word values or mutable authority.

After ordinary bank capture, unchanged banks keep their original owners. A
change outside the geometry mask can lend the original windows, pointer-table
shapes and hints. The invocation still owns its new complete bank capture for
descriptors, roots and GPU execution. A consumed bank change, changed declared
bounds, launch shape or source reopens geometry. Pointer-table observation,
native mapping admission, producer dependencies and physical retirement remain
independent of that pure geometry loan.

## Retained physical input groups

Mapped banks, window directories, hints, image lookups and descriptor materials
lend their original `PhysicalInputs` groups. A private `DataPublication` owns
the group for its retained complete slice and drops its own loan before deciding
whether to overwrite or fork storage. Fallback arena inputs remain local to the
invocation. Changed bytes still pass through actual publication.

Each current `StagePacket` owns its groups, root, pointer witnesses and descriptor
receipts directly, with optional original material and qualifier handles.
Graphics packs material handles into an inline eight-slot prefix in stage order;
dispatch uses slot zero. Null checks lend original stage arrays. Diagnostic
source handles are collected only when enabled. Source, artifact or diagnostic
changes reopen the affected bank read projections. Mapped banks keep their full
coverage and holes even when reads are sparse. Mutable indirect roots retain
their current writable copies and copy-to-consumer dependencies.

Each immutable group with multiple operands builds one admission plan at its
first native consumer. It retains original mapping incarnations and upload
receipts, canonical logical read/write intervals and indices of rows with GPU effects
in the original input group. Later launches admit those owners and borrow the
selected rows. Singletons admit their original row directly, then lend the same
group without allocating a plan. Material metadata budgets reserve the lazy
plan's bounded storage.

The plan cannot lend mutable authority. The recorder still checks each original
mapping against its own admitted set and live incarnation. Prepared upload
receipts remain required. Exact logical effects enter that recorder's existing
ordered footprint, including earlier full overwrites. The original `Launch`
lends selected packet/material rows with its pipeline stage scope; alias and
retirement views retain that same launch. Its only separate buffer rows are exact
dynamic vertex/index/indirect slices. Ordinary dispatches need no derived input
allocation. Ordered sampled selection borrows the original mandatory buffer
groups and their admission plans. Diagnostic and declined group admission read
the original rows without cloning shader spans into fallback storage. Tape
witnesses weakly nominate the same physical input owners. The hazard owner
borrows these rows without a parallel launch inventory or effect union.
Dependency admission remembers prior-writer read visibility during the same
traversal, then discards old history over every current write before inserting concurrent effects. Whole
programmes and supported draw spans share the original tape planner, native
command, storage and physical lease. Mixed streams lend original read rows to
outer hazard history under the tape entry dependency and admit current sampled
images after ordinary writers. Fixed attachment roles and internal transitions
belong to the tape. The separate region unions, executable, slot pool and weak
query rebinding are gone. Source-entry unions retain their external admission
role. Dynamic
vertex, index and indirect ranges keep their original admission. Scene and fade
consumers borrow the same original rows; the stored length preserves operand
ordinals and the final root boundary.

The direct and grouped paths share `admit_mapping` and `admit_upload`, so a new
caller cannot substitute a second interpretation of map or upload ownership.
Static invalid groups retain ordered per-row admission and the original first
fault. Input-authority diagnostics also use the per-row path to preserve roles.
Mapping replacement, CPU writes, GPU writers, image aliases, fault verdicts and
physical retirement keep their existing independent boundaries.

This advances Echora's **Retain mapping and effects** and Fritchii's
**Demand-scoped sampled inputs** under #354. Remaining catalogue work, sparse
vacancy coverage and completed work still need original-game qualification.

Sources: [input group owner](../nvn/src/physical/inputs.rs),
[admission plan](../nvn/src/physical/inputs/plan.rs),
[private publication](../nvn/src/publication.rs),
[native consumer](../nvn/src/execute/buffers.rs),
[resident publication](../host/src/graphics/guest_shaders/resident/publication.rs),
[stage assembly](../host/src/graphics/guest_commands/render/assembly.rs).

## Diagnostics

`nvn_input_plan` reports actual plan requests, complete loans, builds, native
projection rows, original mapping fragments and retained buffer loans.
`nvn_alias_geometry` retains the material request/build/lend/storage-lend and
composed-row counters for this original owner loan, alongside original effect
storage loans across broad generation changes. Split alias segments, their material ordering index and
composite replica certificates are removed. The existing material-lifetime loan
retains one array of original effect owners plus its mapping receipt. New Sources
and new issue prefixes borrow that array in O(1) while current; only a material
or relevant mapping/owner change composes it again. Source-plan reuse alone
cannot cover these changing-source boundaries. Native material
effects each belong to one surface, so sorting their owner array preserves
operation order and binary sparse selection without another ordering index.
Each effect owns its replica readiness flag. The exact replica ledger identity
and writer invalidation qualify that flag. `ready_group_links_bytes` counts
retained reverse-link capacity; effect flags belong to effect metadata. Those
counters establish the reached mechanism, not frame rate or physical transfer
savings.

Detached-submit summaries count successful affine span loans as
`window_row_loans`, separately from
`window_coverage_queries`, which include failed lookups. Compare both with
`window_directory_rows` and `window_piece_uses` to distinguish lookup reuse
from remaining per-invocation work.

Sources: [native row](../nvn/src/map/row.rs),
[window owner](../host/src/graphics/guest_shaders/resident/publication/windows.rs),
[row retention](../host/src/graphics/guest_shaders/resident/publication/windows/rows.rs).
