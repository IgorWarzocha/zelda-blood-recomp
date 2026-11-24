# Zelda's image dataflow on RDNA 4

## Authority and representation

[Texture initialisation](../host/src/graphics/guest_memory/texture/initialise.rs) owns the guest layout, pool incarnation and allocation geometry. The [ordered alias owner](../host/src/graphics/guest_memory/residency/aliases/operation.rs) determines whether raw bytes or an optimal image hold the current version. A non-overwriting raw access must acquire overlapping live image bytes. A complete overwrite may discard the previous version only when no other reader or preservation obligation needs it.

- **Resident replica.** Copy directly between images when one native version owns the complete requested footprint and the exact coordinate, format, aspect, sample and block geometry matches. Partial overlaps, sparse holes or conversion keep their qualified bridge.
- **Transfer-compatible guest bytes.** Use native copies for exact linear ranges and pitches whose physical bytes already match. A general block-linear transformation needs the original conversion, not a wider copy.
- **Complete detile.** Write a private destination image directly when the actual storage view, representation, coverage and enabled format operations allow it. Keep buffer scratch and the exact transfer for masked, unsupported or reverse-alias routes.
- **Demand.** Keep current representations when no relevant writer changed them. Material compatibility does not imply that every deferred image is used. See [sampled image demand](sampled-image-demand.md) for the original selector and byte cut.

Join each bridge to the original writer, exact physical extent, representation change and first consumer. Vulkan copy names do not identify the actual RADV engine or temporary storage. See [residency and engines](rdna4-residency-and-engines.md).

## Compression and attachment lifetime

DCC eligibility depends on creation usage, format compatibility, tiling, access and layout on the actual driver. On GFX12, GENERAL alone does not imply colour DCC is disabled. A qualified image store can retain compression. Check the actual image creation and transition path in the Mesa reference in the [source map](../SOURCE-MAP.md), matching the installed driver revision, rather than inferring compression from the layout or the heap.

Keep compatible rendering open across operations with no real cut. Derive LOAD and STORE from exact subresources, shader and attachment writers, and later observers. STORE_OP_NONE cannot preserve a write. Feedback inside rendering needs the actual guest feedback semantics and the native attachment/descriptor contract. A sample-count resolve is a separate operation from FSR reconstruction, scale or format conversion.

## ASTC blocks and decoded images

The [encoded owner](../nvn/src/astc/encoded.rs) retains pitched compressed blocks for guest transfers and aliases. Normal sampling consumes a decoded image where native ASTC is unavailable. Preserve the original encoding separately where observable. A complete decoded region can go directly to the final storage view when format, mip, layer and bounds permit. For sRGB, qualify an exact UNORM storage and sRGB sampling pair rather than encoding gamma twice. Partial blocks, unsupported views and reverse aliases keep their qualified path.

Use the [multi-engine design](rdna4-multi-engine-design.md) to schedule independent conversions. Scratch and final image versions remain leased through their actual last readers. One conversion workspace must not force unrelated producers to wait if they can afford independent versions.

## Reconstruction and presentation

Carry the selected original HDR, depth and camera forward to reconstruction. Retain stable views where their original image version survives. Lend depth directly only when no intervening writer can alter that version. Derive FSR dependencies from actual passes and subresources, including temporal history and reused pyramid mips.

A present snapshot protects the source from later guest writers. Remove it only with a version that survives all aliases through the last host consumer, or narrow it to the exact required footprint. Combine scaling, colour conversion or a final blit only when the new route preserves the displayed result and removes actual work.

Validate with original operation, image version, accepted copies or conversions, first consumer and last use. Count completed payload separately from requested coverage, cache traffic and externally measured memory service.
