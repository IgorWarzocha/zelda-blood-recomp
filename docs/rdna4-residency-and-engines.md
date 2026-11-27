# RDNA 4 residency, SDMA and video

## Placement and lifetime

Discover queue families, memory requirements and enabled features for the actual Vulkan device. `vulkaninfo --show-video-props` shows physical profiles. A query with `RADV_EXPERIMENTAL=transfer_queue` can identify additional families on eligible RADV builds. It does not enable a family in Zelda or prove execution. Do not hard-code family or memory-type indices.

CPU-visible local storage and GPU-only local storage share the VRAM budget. CPU access to mapped local VRAM traverses the BAR. A GPU access to GTT typically uses the device cache and crosses PCIe on a miss. Neither allocated bytes nor bus capability measures traffic. Read link state for every hop along the PCI path. Track heap budget and per-client DRM allocations separately from live leases and current consumers.

| Class | Placement contract |
| --- | --- |
| Raw guest pools | Prefer local storage within reserve. CPU-visible pools prefer coherent visible local storage. Capability, budget and allocation failures can select coherent system backing. Keep the original mapping, permissions and byte authority. |
| CPU observations | Exact small reads can use a qualified mapped release. Bulk uncached reads can justify staging. The readback owner prefers host-cached coherent memory. Neither storage choice removes the real producer and publication dependencies. |
| Texture representations | Ordinary optimal images prefer local storage. Retained encoded ASTC blocks can use system backing without placing hot decoded samples there. |
| Shader tables and uploads | Keep stable reused GPU lookup tables local where beneficial. Account for suballocation, retained long-lived small leases and idle blocks separately. Stage through system backing only when removed host cost or recurring local reads repay the copy. |
| Presentation | Count history and presented versions through last service. Distinguish guest backing, renderer private images and compositor storage. |

Kernel BO migration can change backing while the Vulkan handle and BDA stay stable. Application sparse bindings are an explicit mapping operation and do not supply automatic fault migration or guest alias authority. Host pointer and dma-buf import share eligible system pages with device consumers and require exact usage, alignment, memory bits and pinned lifetime. They do not place those pages in VRAM. Do not assume pageable local memory or KFD fault retry from driver support for unrelated features.

Follow an actual hot range to placement, original publication and next consumer. Reclaim cold replicas and idle blocks before moving whole pools. Verify actual movement and service with [AMDGPU interfaces](https://docs.kernel.org/gpu/amdgpu/index.html), [DRM fdinfo](https://docs.kernel.org/gpu/drm-usage-stats.html) or a compatible RMV trace. A movement event does not measure transferred PCIe bytes.

When only the compressed ASTC archive exceeds the advisory local reserve, the private texture queue can fill and decode from a compatible nonlocal archive directly. The decoded image stays local and later encoded transfers use the original archive. Lack of system capacity or compatibility keeps the inline path. Compare exact producer/first-consumer receipts before crediting the queue move.

## SDMA

Use SDMA for a substantial, already independent, representation-preserving copy class. It cannot decode ASTC, apply an arbitrary guest swizzle, scale or resolve samples. On [RADV](https://docs.mesa3d.org/drivers/radv.html), a buffer copy on the graphics family can use CP DMA or compute. Transfer-family image copies can take gang compute or use temporary storage if the exact format, tiling, pitch or extent declines SDMA. Inspect `radv_meta_buffer.c`, `radv_meta_copy.c` and `radv_sdma.c` in the Mesa reference described in the [source map](../SOURCE-MAP.md), using the installed driver revision.

Use a producer-specific timeline, exact first-consumer wait and any required ownership transfers. Keep old readers, alias transitions and CPU releases. Compare first-consumer time and actual completion against same-queue execution. Join the DMA ring event to the exact copy being measured.

## Vulkan Video

FFmpeg owns AV1 Vulkan Video decoding on a separate media device. Completed pictures transfer to NV12 and publish through the actual guest plane writer. Decode and transfer ordering must preserve reference history. The dav1d fallback is selected only when opening the decoder and does not take over arbitrary midstream state. VP9 uses a separate CPU decoder and does not inherit the AV1 device receipt.

Distinct output is an option only when the exact profile, format, usage, extent and queue sharing qualify. Separate decode reference lifetime, shown-picture lifetime and readback retirement. Preserve repeated pictures, PTS, colour range and matrix, chroma siting, crop, pitches, fences and end of stream. A GPU-only handoff requires proof of all consumers and exact image and semaphore interoperability, or a renderer device with qualified video support. A matching physical UUID alone cannot share a picture. Real CPU reads keep the canonical plane path.

On unified VCN, decode can accrue under `drm-engine-enc`. Join the actual media client's ring work to its decode calls and completion. Use `tools/profile_video.py` on matched movies. Separate decode, Y/UV copies, delivery, genuine displayed frames, audio underruns and A/V drift. A fast decode with a late display redirects work to the actual publication or graphics consumer.
