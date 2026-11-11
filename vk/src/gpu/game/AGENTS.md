Keep queue dependencies separate from physical completion and CPU publication.

- `dependencies.rs` tracks whole native resources across recordings/submissions, not CPU completion. Preserve producer visibility per consumer stage and all outstanding readers; a readback is a COPY reader until its later writer is ordered, not a global GPU stop.
- Draw, dispatch, immutable buffer copies and shading-rate source reads declare their accesses. Other operations must retain their full before/after memory dependencies until integrated; an image-only layout transition does not publish unrelated writes or protect another resource's reader.
- Imported buffers share an alias domain even when their Vulkan handles differ. Private pooled allocations may use independent native-handle keys only because reuse waits for physical completion. Never clear dependencies merely because commands were submitted.
- `native.rs` consumes the compiler ABI directly: eight canonical Vulkan-stage BDA roots occupy push bytes 0..64; descriptor-heap roots occupy 64..128. Declare every root and indirect resource in `NativeBufferUse`; addresses alone supply neither dependencies nor lifetime.
- Required wave32 stages come from the physical device. Stages which cannot request 32 need compiler subwarp semantics; do not pin all stages or assume the default subgroup is 32.
