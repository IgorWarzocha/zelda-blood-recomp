# Native physical storage

- Placement follows real consumers. Raw and shader-read data preserve the existing local-memory preference; readback remains coherent and preferably host-cached. A mapping does not establish byte authority or completion.
- Query each resource with Vulkan memory requirements 2, including required/preferred dedicated allocation. Bind its original handle to the lease offset and exact requirement size. Keep large or dedicated resources independent.
- Pool only compatible memory types and resource classes. Optimal images never share a block with buffers or linear images; this separates buffer-image granularity domains. Coalesce only returned disjoint regions.
- New pooled reservations use actual remaining device budget and may shrink under pressure. Occupancy percentage alone does not disable pooling; reuse existing regions first. Keep the existing explicit preflight guard and driver failure path.
- A Memory lease returns when its original Buffer/Image is destroyed. Recorded and submitted work, mappings, views, readback and upload observers keep those original resources alive. Never recycle on logical retirement alone.
- Map coherent storage once per original block, and add the bind offset for each resource. No per-buffer unmap/free is valid. Noncoherent storage requires a distinct atom-aligned flush/invalidate contract before it can enter host mapping.
- A block retains the independent Vulkan device lease, never Context. Cached blocks are bounded to one idle block per class and a total byte cap; release excess outside the allocator lock. Allocation, mapping and Vulkan destruction must not occur under that lock.
- Physical allocation witnesses identify shared blocks, so retained products charge actual storage once. Keep driver allocation/map events separate from logical leases, and report reserved/leased/free/idle byte gauges without presenting them as memory bandwidth.
