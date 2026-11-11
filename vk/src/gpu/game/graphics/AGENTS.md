Keep native shader subsets distinct from executable PSOs and GPU/frame progress.

- `libraries.rs` reuses the native preparation scheduler and driver caches. Its retained GPL objects outlive every linked pipeline through physical completion; destroy only after proven device idle, never from a library `Drop` on failed-idle teardown.
- Pre-raster libraries still need valid multisample state unless all required controls are dynamic (09039). Fragment shading-rate state belongs to both shader subsets: match its dynamic declaration and creation values across them (06639), not just the executable link.
- Guest heap shaders canonicalize binding numbers per stage; array cardinalities and guest binding addresses belong only to validated per-draw snapshots. Host overlays own private unregistered descriptors and must retain the descriptor-set ABI.
- Heap root snapshots use the existing physically retired buffer pool. Indirect roots require UNIFORM_BUFFER usage as well as device addresses; heap binaries retain the exact validated image-view/sampler creation facts. Never substitute dummy images for missing guest resources.
- `../../descriptor_heap.rs` owns the revision-1 Vulkan ABI missing from pinned Ash. Compare changes against the system Vulkan registry, not a reference emulator's compatibility ceiling. Keep capability fallback visible.
