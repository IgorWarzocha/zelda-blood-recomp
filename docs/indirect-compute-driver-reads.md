# Resident GPU inputs and exact transfers

Echora checklist: **GPU-written inputs** and **Exact transfers**. Implementation
and existing reference equivalence are distinguished from qualification of this
branch. The checklist remains open until representative local evidence passes.

## Reference mechanisms

| Echora change | Active Rust owner and implementation |
| --- | --- |
| [dc979f0](https://github.com/Mars7x/echora/commit/dc979f0): resident uniforms | Guest constant banks bind their original physical slices in `host/src/graphics/guest_shaders/resident/publication/banks.rs`. The original shader address, declared length and mapping witnesses survive. Native launch uses record uniform reads. Host coherency `capture_pending` excludes accepted GPU authority and same-prefix GPU writes before capturing CPU holes. No CPU copy is needed to turn a resident GPU-written uniform into a shader input. |
| [9f5ba9d](https://github.com/Mars7x/echora/commit/9f5ba9d): resident indices | `guest_commands/render/arguments.rs` binds the original index allocation, sized by direct count or its admitted tail for GPU-selected indirect count/firstIndex. `nvn/src/draw/encode.rs` binds the real Vulkan buffer and offset. The original argument buffer supplies the indirect draw; no index/count CPU observation is introduced. |
| [e014953](https://github.com/Mars7x/echora/commit/e014953): clip dirty uploads to the binding | `nvn/src/footprint.rs`, retained mapping projection, and `guest_memory/coherency/capture.rs` capture the actually admitted CPU input holes, reusing unchanged stamps and excluding GPU-owned bytes. This pass tightens the input footprints upstream. |
| [43ec687](https://github.com/Mars7x/echora/commit/43ec687): native range clear and copy | `nvn/src/commands.rs` resolves exact source and destination spans, uses native fill and copy, and takes a device snapshot when physically overlapping source/destination mappings require it. A full overwrite excludes earlier contents from subsequent reads in the same logical footprint. `guest_commands/transfer.rs` reads only the supplied uniform update bytes. Buffer/image copies attach actual rows, not pitch padding. |

These are already-present mechanisms, not claimed newly removed work. The
legacy renderer is not substituted for native NVN. Earlier qualified
[global buffer read enclosures](global-buffer-read-enclosures.md) and
[retained input projections](retained-input-projections.md) remain in use.

## Additional changes on this branch

### Shader-owned and draw-owned read footprints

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
projection. Retired private slots clear previously populated words that are
now omitted. The declared descriptor extent and logical bank are unchanged.
Scene/fade/fault/diagnostic consumers and unavailable source proofs retain
the prior footprint.

The actual dynamic vertex declaration retains per-binding fetch bounds.
Direct draws and the instance portion of indexed draws clip known fetch
windows. Direct indices use their exact first/count/element width. Indirect
draws use the original 16/20-byte records (excluding small multi-draw stride
holes); 3D mesh arguments use the original 12-byte record. The Vulkan binding
and mapping owners are unchanged. Unknown indexed vertex numbers are never
read back to predict a GPU fetch; large sparse layouts keep a bounded
conservative envelope.

### Indirect compute and mesh mirrors

The original GPU-produced argument binding always supplies dispatch/draw
dimensions. Source analysis also records the may-read masks of compute C0
bytes 4..16 and graphics C0 mesh words at 0x8e0, 0x8e4, 0x8e8, 0x8f0.
Exact scalar literal compute C0 group reads lower to Vulkan's native
[`NumWorkgroups`](https://docs.vulkan.org/refpages/latest/refpages/source/NumWorkgroups.html)
builtin. Their original logical bank reads remain recorded, but they no
longer require physical group-word storage. The physical mask retains vector,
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

### Exact transfer and alias boundaries

Byte-identical pitched color-image aliases now use native buffer/image copies
in both directions, bypassing detile/retile compute, mask upload and conversion
scratch. Full regions or bounded unions of whole format blocks qualify.
Only the exact authoritative rows reach the native copy; arbitrary partial
blocks, unsupported formats and layouts retain the existing masked conversion.
Packed linear seed and ASTC routes are not replaced. Tiled conversion now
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
than 128 disjoint runs fall back to a conservative synchronization envelope;
that does not grant authority to any padding or holes. No padding is published
as a write. The actual CPU observer
and producer-completion path is unchanged; producer observation latency is a
separate checklist owner.

## Existing real evidence and local qualification

The pre-change [foliage argument receipt](../build/diagnostics/20261123T110701.096254Z-performance/foliage-argument-receipt.md)
joined 36 indirect dispatch grids and 111 mesh argument samples, all mesh
triples matching the original GPU count with Y/Z=1. Several foliage families
join the final producer to the consumer at the same physical address,
allocation and offset. This is positive evidence of existing resident
argument consumption, not qualification of this new branch or every uniform
and index writer.

Use [graphics input lineage](graphics-input-lineage.md) and the established
Forest route for the branch gate. Join native uniform, index and indirect
reads to accepted producer/backing incarnations. Separate GPU-authority reads,
CPU holes, seed copies, unchanged stamps, actual transfer bytes and physical
retirements. Compare native argument probe results, conditional work, mapping
revocation, alias content and actual rendered output. Confirm fixed/sparse
constant-bank reads, including private-bank reuse and omitted words, and
direct/instanced/indexed draws. Verify scalar direct and indirect group-count
reads against the dispatch and exercise vector/indexed fallback. Exercise
pitched buffer-to-image and image-to-buffer copies, overlapping copies with
repeated source and destination aliases, fully covered tile windows, disjoint
masks, partial compressed blocks and atomic word edges. Match the original
producer and completed physical work to recorded avoided seed bytes. Retain
PASS12/PASS13 captures with their original grid slices. Build the affected
host, NVN and Ampere components before running: source identity changes and a
cold cache can confound a performance comparison. Local Forest/movie/audio/input
qualification remains required. No game, build or FPS claim from this cloud
pass.

Remaining evidence boundary: dynamically selected indices, unbounded shader
addresses, partial compressed/tiled representations and true CPU-visible
observations cannot be narrowed merely from a declared binding. Investigate
any remaining material waste revealed by their actual local producer joins;
do not assert that every possible transfer is unnecessary or that all
conversions can be eliminated.
