# Forest depth reductions and foliage visibility

The accepted world trace at epochs 4124 and 4125 resolves the camera depth image and its observed descendants. It does not establish a main-camera occlusion pyramid or a foliage consumer of one. Both epochs are from the same 1280×720 Forest route and carry accepted window output receipts. Read from the private `kokiri-world-inputs-20261123T105901Z` capture; no new GPU work was issued.

| Camera-depth path | Accepted position, epoch 4124 | Established use |
| --- | --- | --- |
| D32, 1280×720 → second D32, same extent | (107264, 0, 0) | Copy. The second incarnation is read by scene draws such as (107328, 0, 0). |
| D32 → R32, same extent | (107266, 1, 2) | Fragment Source `690428f8`: one texture sample at guest PC 0x60. The resulting plane is read alongside small shadow D32 views by full-size R8G8B8A8 writers. |
| D32 → half-size R32, R16 and D32 | (107266, 1, 7) | Fragment Source `31d2a8fa`: four-tap gather at 0x60 and three FMNMX.!PT maximum operations at 0xc0, 0xd0 and 0xe0. This is a real depth reduction, one level in the observed path. |
| Half-size R32 → 640×360 R8 | (107269, 1, 2) | Dispatch 40×12×1, followed by four same-size R8 filter dispatches. The half-depth plane also feeds scene draws and the 80×45 R8_UINT output of Fragment Source `a33d4afa`. None is joined to an indirect visibility decision. |

Epoch 4125 repeats the first three operations at (107872, 0, 0), (107874, 2, 2) and (107874, 2, 7). Neither epoch exposes a compute read of the camera D32 itself. The traces also include 4096×4096 D32 reads to volume-image writers. Those are separate physical resources and are not camera-depth consumers.

## What the retained shader products rule out

The 105902 run's consumed artifacts authenticate the draw-list producer `524b8fc7` and pass12 `d55ebdbe`. Their exact SPIR-V does not declare images or issue image operations. They cannot directly sample a depth hierarchy. The draw-list ballot and reservation remain compaction. Its input list could still carry an earlier result supplied through a buffer.

The consumed artifacts of pass13 `84891005`, cover seed `32ef1334` and first cover writer `a53389fa` contain only sampled non-depth image types with ordinary explicit LOD samples. The source's actual opcode/mode is TEX.LZ, fixed at view-relative zero. The two append-writer sources `ea82b899` and `b13a394e` likewise contain only TEX.LZ image sites; their exact consumed artifacts were not present at the retained cache keys. The five sampling sources take their handles from fixed C0 fields. This rules out direct D32 depth-view sampling in the three matched executable products and shader-selected mip operands in all five sources. It does not rule out colour-typed depth data or a view whose base mip already selects a level. The capture does not identify the live views of these buffer-writing consumers.

## Missing edge

`nvn/src/program/world_trace.rs` omits launches with no image writes, then retains only the backward image slice from HDR and origin depth. It does not trace raw aliases, and both exported epochs report clipped rows. Absence in that export is not absence from the command stream.

Before proposing a rejection probe, extend the opted-in argument census with one metadata-only observation at the accepted, ordered compute launch. Select the original foliage Sources by their consumed artifact and record the actual bound sampled view's binding, aspect, mip range, physical incarnation and preceding producer. Borrow the accepted material-binding path, as in `nvn/src/program/probe/planes.rs`, not the unselected catalogue. Include buffer-only launches and retain the original header outputs. If a selected view joins the camera-depth chain, recover the exact PC and trace its sampled value, coordinates, comparison operand and compacted decision for a bounded candidate set. If the join ends at a raw alias, follow that exact copy or publication rather than treating equal dimensions as lineage. This does not require changing FSR or the ordinary recording path.
