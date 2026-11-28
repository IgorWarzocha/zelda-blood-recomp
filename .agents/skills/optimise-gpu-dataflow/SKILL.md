---
name: optimise-gpu-dataflow
description: "Use for GPU submission gaps, repeated uploads or readbacks, broad hazards, resource residency and physical retirement."
---

Optimize end-to-end GPU data supply: cut CPU/driver submission churn, unnecessary Vulkan buffer allocations, and redundant host/device round trips.

## GPU supply & residency rules
- **Eliminate per-object `vkCreateBuffer`/`vkAllocateMemory` churn:** suballocate dynamic uniform/descriptor arrays from a single persistently mapped resident slab buffer with power-of-two size classes (`ARRAY_BYTES` slab), rather than issuing kernel `amdgpu` ioctls per draw/generation.
- **Keep buffer/image pools warm:** only trigger proactive idle pool trimming when free local VRAM headroom is genuinely tight (e.g., `< 128 MiB`), never against a 1 GiB margin on a 16 GiB card; rely on `Error::Memory` full reclaim as the safety fallback.
- **Consult actual Mesa/RADV source** (`~/Server/Frameworks/mesa` on desktop) before blaming hardware limits or assuming driver behavior.
- **Preserve exact GPU memory semantics:** keep LOAD/NONE vs STORE attachment policies accurate to actual shader/attachment writers, keep tiled-image vs raw-buffer aliases and depth repairs exact, and never recycle a buffer or overwrite a slot before actual physical completion.
- **Keep CPU coherency tight:** check small fast-changing overlays/envelopes (`min`/`max`, chunked state tables) before descending into trees or waking fault handlers.
