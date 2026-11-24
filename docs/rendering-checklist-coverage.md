# Rendering checklist coverage

This maps the shader and rendering rows in the [Echora](echora-transfer-checklist.md)
and [Fritchii](fritchii-transfer-checklist.md) checklists to their actual owners.
Source-level implementation and representative desktop acceptance are separate.
An open visual row is not permission to replace an original effect, lower a
count, reuse an older frame or substitute fog parameters.

## Changes in the current implementation series

| Row | Implemented change | Ownership and fallback |
| --- | --- | --- |
| Sampler and geometry limits | [Native vertex admission, PR 344](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/344) admits supported nonunit instance divisors, actual format support and selected-device limits. Generated declarations share their original admitted vertex input. Fetch bounds are retained per binding. | The original logical device and vertex declaration own the proof. Current draw buffers, counts and first instance remain invocation operands. A device that forbids nonzero first instance with nonunit divisors declines unknown indirect values. Empty draws retain their operation and effects without inventing fetches. |
| Sampler and geometry limits | [Sampler qualification](retained-sampler-qualification.md) includes source Dref requirements and the actual depth-format feature. ASTC fallback qualification uses the same physical-format selector as allocation. | Ordinary depth reads remain ordinary reads. Custom border, packed-format, task, stencil and reduction restrictions remain explicit. Native handles and heap descriptors retain the same border registration. |
| Precise invalidation | Original catalogue rows retain successful sampler/view capability qualification. Selected descriptors retain success across their own native variants. | Reuse requires the same enabled logical device, stage and a covered requirement set. Changed rows replace the owner. Failed checks confer no proof. Current descriptor selection, byte authority and physical lifetime remain separate. |
| Scope global buffer reads | [Wide address enclosures, PR 348](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/348) retain unsigned constant-times-index `IMAD.WIDE` address products at full width, including a constant-bank pointer addend. Exact queued selection and general address enclosures share evaluation. | Coefficients sit outside wrapping 32-bit scalar expressions. Arithmetic is checked. Unsupported signed-variable products, ambiguous forms and unproved bounds retain the conservative original path. |
| Precise invalidation | The same PR retains the constant-bank consumption mask of global pointer and scalar recipes. Geometry survives changes to unrelated bank owners. | Current complete bank owners still supply roots and descriptors. Any consumed-bank, launch or declared-bound change rebuilds the geometry. This is not permission to lend stale fog or selector values. |

## Existing mechanisms and the remaining acceptance join

These rows already have substantial native implementations. The remaining
question is which original producer and consumer the failing scene actually
used, including its inputs and receipt. The implementation owners below are
the starting points for a concrete defect; their existence does not establish
correct pixels or completed work.

| Checklist row | Existing source implementation | Evidence needed from the user's desktop run |
| --- | --- | --- |
| Transient aliases | `guest_memory/texture/image/sampled_history.rs` retains the ordered CPU generation. The image binding retains the original pool and texture incarnation. `residency/aliases/operation.rs` and `copies.rs` acquire the selected raw/image owner at the operation cut. Replica nominations in `replicas.rs` are weak and invalidated by intersecting foreign writes or retirement. | Join the transient range, original image/view format and incarnation, any conditional writer, the accepted producer and the first executed sample. A later image at an equal guest address is not the same owner. |
| Compressed alias production | `nvn/src/surface.rs` qualifies mutable BC images and compatible integer block views. `nvn/src/image_footprint.rs` projects integer attachment coordinates to the compressed parent's pixel region. Alias operations bridge exact raw/image ownership; source acquisitions precede destructive alias-copy destinations. `nvn/src/astc/encoded.rs` keeps encoded ASTC bytes separate from the decoded sampled plane. | Join an actually executed integer-view write through its exact region and visibility bridge to the compressed sample. `qualified-surface` and accepted possible writes alone do not prove a predicate passed or a sample executed. |
| Reconstruction quality | `vk/src/gpu/game/scene/camera.rs` and `camera.comp` derive the motion camera from original inputs. `scene/motion/depth.rs` owns depth captures from the defining draw. Motion/history slots retain their original physical lifetime; `scene_motion.comp` qualifies history against current and previous surface depth. | Compare equivalent FSR mode, render dimensions, scene detail, camera and motion, including moving/disoccluded surfaces. Pair the defining depth draw with the history slot actually consumed. |
| White foliage and brush popping | The arithmetic emitter preserves separate FMUL/FADD rounding with `NoContraction`, uses enabled width-specific FMA support and has an exact original unmodified FFMA.RZ helper. Native Position outputs are invariant. Descriptor selection, samplers, device-written mesh counts and alias ownership remain explicit. | Reproduce the white petals by the Talk prompt and stationary-camera bush popping. Capture the failing material's source, inputs, selected image incarnation and depth/colour operands. No source evidence here identifies one of those mechanisms as the visual cause. |
| Culling authority | Native indirect argument conversion keeps actual device-written counts resident and ordered immediately before each consumer. [PASS12 replay](forest-pass12-replay.md) captures original input closure, installed executable, outputs and first canopy/shrub consumers. | Match original named input bytes before comparing exact survivor multisets. Join each survivor list and its real indirect count to the same producer and consuming draw. Count forwarding alone does not establish survivor membership. |
| Depth lineage | Native pre-raster output declarations preserve invariant Position. The graphics pipeline carries the guest clip-depth mode and checks enabled depth-clip-control support. Depth image views retain original subresource storage. | Pair prepass and lit-pass installed expressions, original operand values, selected depth image/subresource and compare/write state. Decorations alone do not prove equal position calculations. The documented PASS12 control has no image slots; do not invent a sampled depth dependency for it. |
| Reports and visibility | `nvn/src/program/observation/reports.rs`, `program/predicate.rs` and the native predicate/clear owners preserve original report values, conditions and actions. [Exact event dependencies](exact-event-dependencies.md) separates original producer receipts from whole-submit retirement. The reports/queue batch owns further changes. | Identify actual occlusion reports, their consumers and conditional draws/clears in the failing occurrence, including skipped writes and nested bodies. A capability-qualified action is not an executed visibility result. |
| Compute wave size and reached work | `vk/src/gpu/game/subgroup_pin.rs` joins enabled stage support, literal local size and the selected device's workgroup-subgroup limit. The native pipeline carries the resulting subgroup policy. | Join slow Forest compute to the installed artifact and pipeline, actual launch, selected subgroup size and same-interval GPU timing. A compiler option or translation request cannot identify the installed executable. |
| Fog and mutable submission inputs | [Original graphics input lineage](graphics-input-lineage.md) follows selected binding ranges, ordinary CPU captures, original source epochs and accepted read/write authority. Its parameter filter can nominate the exact 192-byte range without acquiring extra bytes or forcing a readback. Retained plans reproject newly discovered watches against their original mapping rows. | Join the original CPU mutation and queue cut through refill, sky and fog to the consuming byte version or device dependency. A captured zero range is evidence about that capture, not proof of an erroneous clear. The source-side constant-bank mask must never remove a consumed dependency. |
| Mesh and depth consistency | Native argument conversion preserves the actual source record and current count. The mesh emitter retains the `NumWorkgroups.x` read required by the documented RADV mesh-userdata constraint. Position precision and original depth mode remain explicit. | Join the same culling input version and survivor list to both depth and colour consumers. Compare installed position operands before changing mesh dispatch or count semantics. |

## Verification and handoff

The implementation PRs use scoped compiler checks of the affected workspace
crates, including `host`, and the real shader/native optimizer build steps.
Touched Rust files are formatted and remain below the repository's module size
limit. No synthetic tests, game execution, desktop access or Herdr runs are part
of this series.

The private diagnostic capture directories referenced by earlier investigations
are not part of the cloud source snapshot. Existing capture contracts above
identify the missing joins. Keep the visual and whole-game rows open until the
assembled batch is exercised on the user's desktop. Report counters for work
removed separately from completed/displayed frame rate; no FPS gain is inferred
from source inspection or a successful build.
