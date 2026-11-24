# Retained sampler and view qualification

## Repeated work in the original path

The accepted Forest capture `20261124T021716.569397Z-performance` contains
348 CPU stacks through `sampler_uses::Requirement`, all on preparation thread
3211893. At sampler time 189376.078339790, the positive chain is
`SipHasher::write → hash_one<Requirement> → HashMap<Requirement>::insert →
Descriptors<CheckedView>::select → Selections::select`.
The sample belongs to source
`41cd2f842a22857f16d3a7bd64afef1a3d9f265d`, accepted through main
`f23d82642491716df8c3b06f2b9b6675fb8891d4`.
The full 38-second sampler contains 16,362 records. These are stack samples,
not calls, service time, or an exact displayed-frame interval.

On a new descriptor selection, the old path visited each image instruction,
matching group, admitted sampler and admitted image. It repeatedly decoded the
same 44-byte sampler parameters and hashed full border/options/view tuples into
a new set. Material retention already exists. This change removes repeated
scalar derivation inside a material miss at its original immutable row owners.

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

For one fixed view class, stage and native device, each rejection is an
obligation AND its existing view/device predicate. Rejecting if any admitted
sampler fails therefore equals applying those predicates once to the OR of
the admitted samplers' obligations. Custom stencil mismatch implies custom
border in every constructed projection, and union preserves that implication.
Both min and max have the same view compatibility predicates. Their actual
native reduction modes remain distinct.

The projection does not carry sampler or image identity, current registration,
numeric component typing, byte authority, physical lifetime or completion.
It cannot qualify a selected pair. The native owner still checks the original
enabled device and actual captured format, aspects, swizzle and stage.

The existing native rules correspond to Vulkan's
[custom border colour](https://docs.vulkan.org/spec/latest/chapters/samplers.html),
[border image swizzle](https://docs.vulkan.org/refpages/latest/refpages/source/VK_EXT_border_color_swizzle.html)
and [min/max component mapping](https://docs.vulkan.org/refpages/latest/refpages/source/VkPhysicalDeviceSamplerFilterMinmaxProperties.html)
contracts. This change does not broaden those rules.

## Original owners and invalidation

| Retained product | Original owner | Admission and retirement |
| --- | --- | --- |
| Successful float/integer decode, original create info/options and obligations | Each entry in immutable `SamplerRows` | The original captured raw row owns two inline cells. A changed row produces a new owner. Failed decode is not retained. |
| Complete-array obligation union for each numeric variant | The same `SamplerRows` | Only an opaque handle can request this product. The original captured sampler ordinals define its members. |
| Unique format/aspect/swizzle classes | Immutable `CatalogueRows`, or the direct selected group | Derived only from the captured `CheckedView` rows. It performs no input reads, view creation, registration lookup or physical admission. |
| Group/direct obligations and stage | One selected `Descriptors` product | The original analysis instructions, descriptor book/slot receipts and word filtering create the product. Material/native admission consumes it. |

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
Only successful pure decoding is retained. In the known-word path it still
precedes image lookup. Capability qualification stays at the original material
native-admission boundary. The old requirement hash set had no stable iteration
order, and the exposed incompatible-view error remains the same. Class sorting
does not move a guest read, resource realization or reached parameter fault.

## Retention charge

The map charges the full `SamplerEntry`, including both inline decoded cells.
The shared catalogue reserves an Arc header plus one view-class slot per
captured row before lazy projection. The resulting deduplicated allocation
cannot exceed that bound. Direct group class allocations and selected obligation
vector capacities are private material metadata. Shared catalogue projections
are charged once at their original owner. Existing retirement releases them
with that owner, while in-flight material/native owners retain their lifetimes.

## Original-input qualification and counters

The source review compares this change with accepted main `f23d8264`.
Independent source review found no concrete regression in projection equivalence,
exact pair admission, parameter faults or ownership charging. Rust formatting
and whitespace checks pass. All touched handwritten Rust sources are below
500 lines, with a maximum of 391.

An isolated release host check passed with installed Rust/Cargo 1.100.0. Cargo
reported fresh:false artifacts for this worktree's host, nvn and vk sources at
functional commit 5bf80803. Removing the extraction's unused import was then
qualified by a second scoped host check at
9599c28c1340e4cf634baed35aac1173c6ac0cf7. Source hashes stayed unchanged through
each check. Private receipts retain the exact toolchain paths, verbose versions,
commands and artifact source paths. Both run-owned CPU slices are retired.

The [assembled original Forest gate](reference-checklist-qualification-20261124.md)
passed at source `5fe3ec9a`, with retained sampler products positively reached
and actual host/compositor exit receipts. No displayed-rate or GPU throughput
improvement is claimed.

The existing `nvn_view_effects` trace record now includes these cumulative
process counters, joined to the existing request ordinal:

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

The original Forest gate positively reached retained decoded variants, opaque
unions and view projections. Its 10,164 CPU samples contain no stack naming the
removed full requirement-hash type. This is a bounded observation, not proof of
absence outside the recording. Counter differences establish reached construction and
consumption only. They do not prove a particular sampler instruction executed,
device completion, invocation latency or FPS. Original unsupported classes
retain their existing decline path, and unexercised classes remain source
equivalence claims.

Private evidence and checkpoint data live under
`build/sampler-qualification-private/`. Broader sampler/geometry limits,
pipeline preparation, precise invalidation and the 60 FPS goal remain open.
