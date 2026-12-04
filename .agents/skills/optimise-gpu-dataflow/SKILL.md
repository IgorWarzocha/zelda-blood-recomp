---
name: optimise-gpu-dataflow
description: "Use for GPU submission gaps, repeated uploads or readbacks, broad hazards, resource residency and physical retirement."
---

Optimize end-to-end GPU data supply: cut CPU/driver submission churn, unnecessary Vulkan buffer allocations, and redundant host/device round trips.

## GPU supply & residency rules
- **Eliminate per-object `vkCreateBuffer`/`vkAllocateMemory` churn:** suballocate dynamic uniform/descriptor arrays from a single persistently mapped resident slab buffer with power-of-two size classes (`ARRAY_BYTES` slab), rather than issuing kernel `amdgpu` ioctls per draw/generation.
- **Use per-slice weak mapping witnesses for virtual-pool caches:** never key shared virtual-pool textures/surfaces by a global unmap epoch (`mapping_cut` / `mapping_revision`) — one unrelated `nvnMemoryPoolMapVirtual` busts every untouched render target and multiplies live `VkImage` VRAM by 10×+ (`pool=14`). Track per-slice `WeakMapWitness`es with zero strong buffer/pool refs so only affected ranges invalidate.
- **Retire prior swapchain image submissions before `MAILBOX` reuse:** wait/retire any in-flight GPU work targeting an acquired swapchain image before reusing it under `MAILBOX` present mode to prevent 64×64 tile checkerboard corruption.
- **Compress emulated ASTC textures to BC7 on GPU:** GPU compute `ASTC → BC7` transcoding (with capture GTT reclaim) keeps desktop VRAM safely inside 16 GiB (`~6.6 GiB` vs `17.85 GiB` RGBA8) without hurting visual fidelity.
- **Keep `OrderedBatch` fusion granular (`24..32` fragments) and always `lend` pre-recorded unlinked programs:** raising pooled `max_fragments` (`24..32 → 128`) or folding small unlinked programs into `self.pending` starves `nvn-record-*` parallelism and regresses serial `nvn_issue` (`+5.2 ms/f`).
- **1-level sparse flat GPU tables on RADV GFX12:** require `sparseBinding + sparseResidencyBuffer + sparseResidencyAliased`, bind every unmapped slab to one shared zeroed 64 KiB `VkDeviceMemory` (eliminates null-PRT reads / GFX12 `has_smem_with_null_prt_bug`), suballocate active slabs from `4 MiB` `DEVICE_ADDRESS` coherent ReBAR chunks, and `sfence` before `vkQueueBindSparse` + fence wait.
- **RADV render-pass & barrier reality:** RADV ignores `VK_ATTACHMENT_STORE_OP_NONE` (always use `STORE` to avoid `Cut::StorePolicy`), and global `VkMemoryBarrier2` / `TRANSFER_WRITE` buffer barriers trigger full L2 `RELEASE_MEM_PWS` flushes. Hoist non-conflicting `Op::Copy` transfers before `vkCmdBeginRendering` with one coalesced barrier to cut mid-pass `cmd_buf` splits in half, and only emit in-RP `BY_REGION` barriers (`VK_KHR_dynamic_rendering_local_read`) when both src and dst stay within `FRAMEBUFFER_STAGES`.
- **Keep buffer/image pools warm:** only trigger proactive idle pool trimming when free local VRAM headroom is genuinely tight (e.g., `< 128 MiB`), never against a 1 GiB margin on a 16 GiB card; rely on `Error::Memory` full reclaim as the safety fallback.
- **Consult actual Mesa/RADV source** (`~/Server/Frameworks/mesa` on desktop) before blaming hardware limits or assuming driver behavior.
- **Preserve exact GPU memory semantics:** keep LOAD/NONE vs STORE attachment policies accurate to actual shader/attachment writers, keep tiled-image vs raw-buffer aliases and depth repairs exact, and never recycle a buffer or overwrite a slot before actual physical completion.
- **Keep CPU coherency tight:** check small fast-changing overlays/envelopes (`min`/`max`, chunked state tables) before descending into trees or waking fault handlers.
