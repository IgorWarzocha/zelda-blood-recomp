# Retained sampler and view qualification

Immutable sampler and view rows retain decoding, capability classes and successful device qualification. Material selection still owns the original admitted pairs and current resource authority.

## Native capability obligations

`vk::graphics::SamplerViewRequirements` is owned by the native sampler
capability implementation. It projects exactly the fields consumed by
`RetainedDevice::sampler_view_supported`.

| Obligation | Original sampler condition | Existing view/device checks |
| --- | --- | --- |
| Custom border | Custom border words are present | Task stage and packed-format restrictions |
| Custom stencil mismatch | Custom border R and G words differ | Stencil aspect restriction |
| Border swizzle | Custom border or integer/float opaque black | Actual nonidentity view swizzle and enabled image-border-swizzle feature |
| Min/max | Reduction differs from weighted average | Stencil restriction, actual format support and component-mapping capability |
| Depth comparison | The source image operation requests Dref | Depth-only aspect and the actual format's `SAMPLED_IMAGE_DEPTH_COMPARISON` feature |

For one fixed view class, stage and native device, each rejection is an
obligation AND its existing view/device predicate. Rejecting if any admitted
sampler fails therefore equals applying those predicates once to the OR of
the admitted samplers' obligations. Custom stencil mismatch implies custom
border in every constructed projection, and union preserves that implication.
Both min and max have the same view compatibility predicates. Their actual
native reduction modes remain distinct.

Depth comparison comes from `ImageUse::comparison`, including opaque-handle
uses. Merely reading a depth image does not request comparison. The descriptor
capture therefore includes comparison operations even when all samplers use
ordinary borders and weighted-average reduction. The emitter's existing
depth-typed binding eligibility and native sampler compare enable/op remain
separate.

The projection does not carry sampler or image identity, current registration,
numeric component typing, byte authority, physical lifetime or completion.
It cannot qualify a selected pair. The native owner still checks the original
enabled device and actual captured format, aspects, swizzle and stage.

The native rules correspond to Vulkan's
[custom border colour](https://docs.vulkan.org/spec/latest/chapters/samplers.html),
[border image swizzle](https://docs.vulkan.org/refpages/latest/refpages/source/VK_EXT_border_color_swizzle.html)
and [min/max component mapping](https://docs.vulkan.org/refpages/latest/refpages/source/VkPhysicalDeviceSamplerFilterMinmaxProperties.html)
contracts. Depth comparison also enforces
[`vkCmdDraw` VUID 06479](https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdDraw.html).

Captured texture metadata retains the guest format. On a device without native
ASTC LDR, allocation and sampler qualification now share `Format::emulated`:
both select the decoded RGBA UNORM/SRGB format. Min/max qualification therefore
queries the format the physical sampled view actually uses. Native ASTC and
other formats retain their original selection. This performs no image creation,
input acquisition or decode.

## Original owners and invalidation

| Retained product | Original owner | Admission and retirement |
| --- | --- | --- |
| Successful float/integer decode, original create info/options and obligations | Each entry in immutable `SamplerRows` | The original captured raw row owns two inline cells. A changed row produces a new owner. Failed decode is not retained. |
| Complete-array obligation union for each numeric variant | The same `SamplerRows` | Only an opaque handle can request this product. The original captured sampler ordinals define its members. |
| Unique format/aspect/swizzle classes | Immutable `CatalogueRows`, or the direct selected group | Derived only from the captured `CheckedView` rows. It performs no input reads, view creation, registration lookup or physical admission. |
| Group/direct obligations and stage | One selected `Descriptors` product | The original analysis instructions, descriptor book/slot receipts and word filtering create the product. Material/native admission consumes it. |
| Successful catalogue capability proof | Original immutable `CatalogueRows` | One inline cell records the original logical device, exact stage flags and accepted obligation set. Later selected materials can borrow it for covered obligations only. |
| Successful selected-pair capability proof | The selected `Descriptors` product | One inline cell lends success across its native variants or a later build retry on the same logical device. |

A known word first looks up its exact sampler ordinal and performs the same
parameter validation, then looks up its exact image ordinal. It never borrows
the complete-array union. Equal scalar view classes can combine obligations
only after both original pairs have independently passed that selection.

An opaque word already admits every sampler in this exact captured sampler
directory against every image in its matching group. Only that existing
Cartesian eligibility set is folded. Repeated uses of the same selected group
merge their obligations without revisiting its image rows.

The original sampler and view registration/book qualification remains upstream.
Changing an admitted sampler or view replaces the affected immutable row owner.
An unchanged owner can lend its scalar product. No global cache, historical
identity bank, registry rebuild or new physical owner is introduced.

The catalogue proof covers a request precisely when the logical device and stage
match and unioning the request's obligations adds nothing to the accepted set.
The view classes belong to that same original catalogue. This avoids revisiting
all classes when another material borrows unchanged rows. It does not join
unrelated equal-looking catalogues or lend selected-pair authority.

Both proof cells retain the first successful qualification only. A changed
device, stage or uncovered obligation runs the original checks; a failure is
never published. Racing successful publications may leave the first proof in
place, but each caller has already completed its own checks. Replacing rows
replaces their owner and proof. Capturing selected uses resets that selected
product's proof. No resource or device lifetime is retained by the scalar
device token.

## Semantics and faults

The raw 44-byte guest sampler state, wrap policy and original logical ordinal
remain in the captured owner. The existing `sampler::native` decoder still
decides numeric interpretation from the image declaration. Signed and unsigned
integer declarations retain their existing integer path, while float uses its
own decoded variant. Exact component declarations, comparison enable/op,
depth/aspect selection, custom words, min/max mode and enabled native creation
checks remain unchanged.

Native float, integer and mixed `SamplerArray` construction borrows the same
successful decoded create info and options. Native creation still runs through
`sampler_with_options`. Heap border registration, descriptor ownership and
command lifetime are unchanged.

Parameter validation retains image-use/group order and sorted sampler order.
Only successful pure decoding and capability qualification are retained. In the known-word path decoding still
precedes image lookup. Capability qualification stays at the original material
native-admission boundary. Capability rejection exposes the incompatible-view error. Class sorting
does not move a guest read, resource realization or reached parameter fault.

## Retention charge

The map charges the full `SamplerEntry`, including both inline decoded cells.
The shared catalogue reserves an Arc header plus one view-class slot per
captured row before lazy projection. The resulting deduplicated allocation
cannot exceed that bound. Direct group class allocations and selected obligation
vector capacities and the selected proof cell are private material metadata.
`size_of::<CatalogueRows<_>>()` includes the shared catalogue's proof cell.
Shared catalogue projections
are charged once at their original owner. Existing retirement releases them
with that owner, while in-flight material/native owners retain their lifetimes.

## Diagnostics

Join cumulative `nvn_view_effects` counters to the request ordinal. They count construction and admission, not shader execution or completion.

| Counter | Meaning |
| --- | --- |
| `sampler_captures` | Descriptor captures entering the nontrivial sampler path |
| `sampler_known_pairs` | Exact admitted sampler/image pairs contributing obligations |
| `sampler_opaque_uses` | Nonempty opaque group uses consuming the complete union |
| `sampler_decoded_variants` | Successful per-entry float/integer cells published |
| `sampler_union_products` | Successful complete-array numeric unions published |
| `sampler_view_products` | Original catalogue/direct class projections constructed |
| `sampler_view_rows` | Captured rows visited by those projections, including nulls |
| `sampler_view_classes` | Unique image classes retained by those projections |
| `sampler_view_checks` | Actual native view capability check attempts |
| `sampler_qualification_loans` | Selected products borrowing their own successful capability result |
| `sampler_catalogue_loans` | Selected group requests borrowing a covered original catalogue result |
