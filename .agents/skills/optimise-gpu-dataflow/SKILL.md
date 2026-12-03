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
- **Size CB fusion budgets to avoid premature query drains:** keep pooled CB fusion caps and lightweight non-draw op weights (e.g. `TileTransfer`) balanced so streams are not split mid-frame into extra `q_fin` `WAIT` query-copy drains.
- **Keep buffer/image pools warm:** only trigger proactive idle pool trimming when free local VRAM headroom is genuinely tight (e.g., `< 128 MiB`), never against a 1 GiB margin on a 16 GiB card; rely on `Error::Memory` full reclaim as the safety fallback.
- **Consult actual Mesa/RADV source** (`~/Server/Frameworks/mesa` on desktop) before blaming hardware limits or assuming driver behavior.
- **Preserve exact GPU memory semantics:** keep LOAD/NONE vs STORE attachment policies accurate to actual shader/attachment writers, keep tiled-image vs raw-buffer aliases and depth repairs exact, and never recycle a buffer or overwrite a slot before actual physical completion.
- **Keep CPU coherency tight:** check small fast-changing overlays/envelopes (`min`/`max`, chunked state tables) before descending into trees or waking fault handlers.
