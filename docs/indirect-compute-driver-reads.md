# Resident GPU inputs and exact transfers

Ordered admission derives physical buffer dependencies from the original shader and draw. Native commands consume the admitted footprints without repeating logical address resolution. Unknown or dynamic inputs keep their required coverage.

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
