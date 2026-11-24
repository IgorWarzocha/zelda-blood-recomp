# Resident GPU inputs and exact transfers

Ordered admission derives physical buffer dependencies from the original shader and draw. Native commands consume the admitted footprints without repeating logical address resolution. Unknown or dynamic inputs keep their required coverage.

## Admitted analysis through publication

`StageTemplate` already owns successful analysis for its exact `Source`.
`PacketInputs` borrows that same owner through materialisation. Publication
qualifies the source analysis against the selected artifact's native constant
interface once per retained `Facts` product. Both sparse bank footprints and
indirect driver-word masks consume that qualification. Packet hits no longer
probe analysis readiness, fetch another analysis `Arc`, or compare the same
constant-interface vectors again.

This removes repeated qualification. The exact template's analysis was already
ready on this path. Current launch patches, diagnostics and scene requirements
still determine which physical words are needed. Source or artifact changes
reopen compatibility. Mapping, authority, observation and physical completion
keep their existing owners.

## Shader-owned and draw-owned read footprints

Source analysis retains a bounded union of all fixed constant-bank reads,
including logical pointer/selection inputs. Subword accesses conservatively
retain their containing words. Indexed/unknown accesses revoke the sparse
proof. The physical bank publication accepts the source proof only when it
matches the artifact's native constant interface, retains all original mapping
witnesses and the declared descriptor extent, and lends the admitted read
slices to each consumer. Thus unrelated leading bytes and interior holes no
longer force a CPU seed or GPU dependency. Immutable private banks also borrow
the original fixed-word selection: dense publication skips holes, sparse
publication selects only admitted words, and equality uses the selected
projection. Recycled private slots clear stale words outside the new selection.
The declared descriptor extent and logical bank stay intact. Scene, fade,
fault and diagnostic consumers, or an unavailable source proof, require the
conservative footprint.

The actual dynamic vertex declaration retains per-binding fetch bounds.
Direct draws and the instance portion of indexed draws clip known fetch
windows. Direct indices use their exact first/count/element width. Indirect
draws use the original 16/20-byte records (excluding small multi-draw stride
holes); 3D mesh arguments use the original 12-byte record. The Vulkan binding
and mapping owners are unchanged. Unknown indexed vertex numbers are never
read back to predict a GPU fetch; large sparse layouts keep a bounded
conservative envelope.

## Indirect compute and mesh mirrors

The original GPU-produced argument binding always supplies dispatch/draw
dimensions. Source analysis also records the may-read masks of compute C0
bytes 4..16 and graphics C0 mesh words at 0x8e0, 0x8e4, 0x8e8, 0x8f0.
Exact scalar literal compute C0 group reads lower to Vulkan's native
[`NumWorkgroups`](https://docs.vulkan.org/refpages/latest/refpages/source/NumWorkgroups.html)
builtin. Their original logical bank reads remain recorded without physical
group-word storage. The physical mask retains vector,
indexed and otherwise unproved accesses. An empty physical mask omits the
C0 patch/allocation and allows ordinary immutable publication where the root
is unchanged. Direct private publication also excludes proven unused group
words. Otherwise record only the
necessary contiguous group-word patch; a disjoint X/Z mask deliberately uses
one copy rather than two. In the NVN 1D mesh ABI, the original count still
supplies the Vulkan triple and the original first group still patches the
required root. The optional first group mirror in C0 is independently qualified.
No GPU-authored argument becomes a CPU scalar. Logical driver patch unknowns
remain unchanged for resource selection. Indexed reads, unavailable/mismatched
source analysis, scene requirements and configured snapshot capture retain
the previous conservative path.

## Exact transfer and alias boundaries

Byte-identical pitched colour-image aliases use native buffer/image copies
in both directions, bypassing detile/retile compute, mask upload and conversion
scratch. Full regions or bounded unions of whole format blocks qualify.
Only the exact authoritative rows reach the native copy; arbitrary partial
blocks, unsupported formats and layouts retain the existing masked conversion.
Packed linear seed and ASTC keep their separate paths. Tiled conversion
qualifies each original chunk or narrowed rectangle against exact authoritative
coverage. A fully overwritten rectangle needs neither an old-image seed nor
an authority mask. Partial blocks keep the preservation path. The
`nvn_tile_alias_window` trace reports avoided conventional-image seed bytes;
that is recorded logical work, not completed traffic or measured bandwidth.

Overlapping buffer copies snapshot only the unique physical source bytes
that intersect destination writes, before issuing the first destination write.
Other source slices feed the original ordered destination stream directly.
Repeated source aliases share the preserved bytes; ordered destination aliases
retain their original order. Each native copy respects the Vulkan
[non-overlap requirement](https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdCopyBuffer.html).

Exact pitched buffer runs survive into physical dependency planning, including
grouped image readback ranges. Tiled raw hazards retain disjoint word-rounded
runs (32-bit containing words are needed for shader reads and atomic edges).
Standalone, grouped and packed conversion consume the same footprint. More
than 128 disjoint runs fall back to a conservative synchronisation envelope.
That envelope grants no byte authority to padding or holes. CPU observation
still requires the original producer and publication receipts.

## Checklist coverage and remaining qualification

[PR #339](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/339)
already supplied the residency and exact-transfer mechanisms below. The admitted
analysis handoff extends that owner chain without replacing those mechanisms.

| Checklist scope | Existing source owners | Remaining original-workload evidence |
| --- | --- | --- |
| GPU-written uniforms | `resident/publication/banks.rs` retains mapped bank slices and sparse fixed reads. `nvn/src/execute/buffers.rs` carries the admitted raw dependencies to native execution. | Join each actual writer to its selected uniform consumer, including remaps and CPU access. |
| GPU-written indices and indirect arguments | `host/src/graphics/guest_commands/render/arguments.rs`, `host/src/graphics/guest_commands/compute.rs` and `nvn/src/draw/vertex_input.rs` retain original argument buffers, exact known windows and mapping owners. Unknown index values keep conservative vertex coverage. | Join original records, accepted GPU work and consumed versions in the desktop capture. |
| Indirect driver mirrors | `ampere-spirv/src/emit/native/constants.rs` emits native `NumWorkgroups`. Source analysis, resident inputs and native argument recorders retain the necessary mirror masks. | Exercise scalar, vector, indexed, scene and diagnostic consumers with the actual shader payloads. |
| Exact uploads and image aliases | `nvn/src/publication/bank.rs`, `nvn/src/tiling/linear.rs`, `nvn/src/tiling/window.rs` and `nvn/src/region.rs` retain selected bank words, exact whole blocks and preservation for partial writes. | Qualify partial tile and compressed routes through actual consumer completion. |
| Overlapping copies and observation | `nvn/src/commands/overlapping.rs` preserves threatened source bytes before ordered writes. `nvn/src/resource_read.rs` groups exact target runs without granting authority to holes. | Verify aliased original ranges, concurrent stores, fault verdicts and release visibility in the desktop capture. |

The cloud host build checks these source paths. It does not establish frame
rate, transferred traffic, correctness of the displayed scene or completion of
the checklist's original-game qualification.
