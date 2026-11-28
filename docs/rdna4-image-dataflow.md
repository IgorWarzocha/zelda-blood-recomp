# Zelda's image dataflow on RDNA 4

## Authority and representation

[Texture initialisation](../host/src/graphics/guest_memory/texture/initialise.rs) owns the guest layout, pool incarnation and allocation geometry. The [ordered alias owner](../host/src/graphics/guest_memory/residency/aliases/operation.rs) determines whether raw bytes or an optimal image hold the current version. A non-overwriting raw access must acquire overlapping live image bytes. A complete overwrite may discard the previous version only when no other reader or preservation obligation needs it.

- **Resident replica.** Copy directly between images when one native version owns the complete requested footprint and the exact coordinate, format, aspect, sample and block geometry matches. Partial overlaps, sparse holes or conversion keep their qualified bridge.
- **Transfer-compatible guest bytes.** Use native copies for exact linear ranges and pitches whose physical bytes already match. Keep the original conversion for general block-linear transformations.
- **Complete detile.** Write a private destination image directly when the actual storage view, representation, coverage and enabled format operations allow it. Keep buffer scratch and the exact transfer for masked, unsupported or reverse-alias routes.
- **Demand.** Keep current representations when no relevant writer changed them. Material compatibility does not imply that every deferred image is used.

Join each bridge to the original writer, exact physical extent, representation change and first consumer.

## Sampled input demand

Ordered selection lends only provable handle values from the current producer, including resident fill or copy bytes when known. An in-operation writer or an unresolved selector retains the original binding and fault path. Writer indexes can rule out a loan, but cannot supply a value, image authority or completion. No readback is introduced to narrow a material.

Required byte rows use ordinary capture. Optional unguarded CPU-backed rows may retain their pre-write generation at the same cut. Native write faults and checked host writes preserve changed pages. A later selection fills from that generation, not current RAM. Guarded, pinned, unwatchable and over-budget rows retain the ordinary path. Qualified inputs and transfers stay live through physical last use.

## Placement and transfer engines

Track the actual backing rather than the Vulkan handle. CPU access to mapped local VRAM traverses the BAR. GPU access to system backing can hit the device cache before crossing PCIe. Host-pointer and DMA-BUF import do not place system pages in VRAM. Account for GPU allocation, live leases and actual traffic separately.

Use SDMA for independent representation-preserving copies. On RADV, graphics-family buffer copies can use CP DMA or compute. A transfer-family image copy can use gang compute or temporary storage when its layout declines SDMA. Inspect `radv_meta_buffer.c`, `radv_meta_copy.c` and `radv_sdma.c` at the installed driver revision. An advertised transfer family is not evidence of use. Join the actual ring event and completion to the original copy.

## Compression and attachment lifetime

DCC eligibility depends on creation usage, format compatibility, tiling, access and layout on the actual driver. On GFX12, GENERAL alone does not imply colour DCC is disabled. A qualified image store can retain compression. Use the read-only [Mesa checkout](../SOURCE-MAP.md#machines-and-project-roots) at the revision matching the installed driver. Trace the image's creation and transitions through RADV to confirm its compression state.

Keep compatible rendering open across operations with no real cut. Derive LOAD and STORE from exact subresources, shader and attachment writers, and later observers. STORE_OP_NONE cannot preserve a write. Feedback inside rendering needs the actual guest feedback semantics and the native attachment/descriptor contract. A sample-count resolve is a separate operation from FSR reconstruction, scale or format conversion.

## ASTC blocks and decoded images

The [encoded owner](../nvn/src/astc/encoded.rs) retains pitched compressed blocks for guest transfers and aliases. Normal sampling consumes a decoded image where native ASTC is unavailable. Preserve the original encoding separately where observable. A complete decoded region can go directly to the final storage view when format, mip, layer and bounds permit. For sRGB, qualify an exact UNORM storage and sRGB sampling pair so gamma is applied once. Partial blocks, unsupported views and reverse aliases keep their qualified path.

Use the same [queue ownership rules](zelda-performance-direction.md#schedule-resources-around-real-consumers) for independent conversions. Scratch and final image versions remain leased through their actual last readers. One conversion workspace must not force unrelated producers to wait if they can afford independent versions.

## Reconstruction and presentation

Carry the selected original HDR, depth and camera forward to reconstruction. Retain stable views where their original image version survives. Lend depth directly only when no intervening writer can alter that version. Derive FSR dependencies from actual passes and subresources, including temporal history and reused pyramid mips.

A present snapshot protects the source from later guest writers. Remove it only with a version that survives all aliases through the last host consumer, or narrow it to the exact required footprint. Combine scaling, colour conversion or a final blit only when the new route preserves the displayed result and removes actual work.

Validate with original operation, image version, accepted copies or conversions, first consumer and last use. Count completed payload separately from requested coverage, cache traffic and externally measured memory service.
