# Publication buffers and original physical allocation ownership

The per-slot publication representation creates distinct Vulkan buffer handles,
but **does not create a distinct Vulkan memory allocation for each slot**. Both
baseline arena pages and retained slots use the same physical allocator. There
is no allocator implementation change between baseline c6f2e7ae and candidate 09121f92.
No new device query or workload was run for this inspection.

## Exact producer and allocator path

`nvn/src/publication/storage.rs::Store::acquire` rounds the logical record size to
256 bytes and calls `allocation::Buffer::shader_data`. That same constructor is
used by `upload_arena::Uploads` for the baseline shader-data arena.
`allocation.rs::Buffer::create` queries `Request::buffer`, chooses coherent
host-visible storage with a device-local preference, and binds the handle at the
original `Memory` lease offset. Both matched game logs select memory type 3 with
DEVICE_LOCAL, HOST_VISIBLE and HOST_COHERENT properties.

`allocation/request.rs` queries Vulkan requirements2, including dedicated
requirements. `allocation/pool.rs` groups compatible memory types and separates
buffers from optimal images. The normal target physical block sizes are 1 MiB for
requirements up to 64 KiB, 4 MiB up to 1 MiB and 16 MiB for larger requirements. A resource
is pooled only when its requirement is at most a quarter of the selected block,
its alignment fits and it does not request dedicated storage. Small heaps and
actual remaining device budget can reduce a new block; existing compatible free
regions are reused before reserving another block.

`Page::take` leases only the queried requirement bytes at the queried alignment.
`Memory::mapped` adds that original offset to the block's single coherent mapping.
`Memory::drop` returns the lease only after the original Buffer dies; adjacent free
ranges coalesce. Recorded/submitted spans keep that Buffer alive. Partially occupied
blocks stay resident while any lease remains. Entirely idle blocks have an existing
128 MiB global bound and four-block per-class bound. These policies were already
present in the baseline; no budget is changed by this finding.

## Selected RADV requirement proof

The installed-version source is Mesa 26.2.5 from the existing official release
archive. `src/amd/vulkan/radv_buffer.c`, lines 185–228, has SHA256
`46bf2451d1b9c3f06bcd842d5f84019dec7e0bf5f8ca2e3d9b2008c822678398`.
For the ordinary non-sparse buffer flags and usage created by this owner, it
returns 16-byte alignment, size rounded to 16 bytes, and neither required nor
preferred dedicated allocation. The special preprocess and acceleration-structure
usage exceptions are absent here. Every publication size is already 256-byte
aligned, so its queried lease size equals `Buffer.size` on this driver. Hidden
per-slot 64 KiB padding or one dedicated allocation per small slot is ruled out.

Primary sources: [Mesa 26.2.5 release](https://archive.mesa3d.org/mesa-26.2.5.tar.xz),
[selected RADV implementation](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_buffer.c),
[Vulkan memory requirements](https://docs.vulkan.org/refpages/latest/refpages/source/VkMemoryRequirements.html)
and [buffer memory binding](https://docs.vulkan.org/refpages/latest/refpages/source/vkBindBufferMemory.html).
The Vulkan contract defines the resource's required size and offset alignment;
binding consumes that range inside the selected memory object.

## What differs and what the counters prove

The baseline transient shader-data arena packs complete root/private-bank/directory
records into 1 MiB or larger VkBuffer pages, with at least 256-byte invocation alignment.
Its retained upload products use existing size-class pages. Publication instead
holds an independently recyclable Buffer lease for each component, still inside
shared physical blocks. This changes spatial packing and lease lifetime. It can
leave different partially occupied blocks or additional original buffers alive,
but source structure alone does not quantify that effect.

`nvn_data_publication.physical_live_bytes` counts aligned Buffer bytes until actual
Buffer destruction. On this selected driver that equals the publication leases'
requirement sizes. It excludes unused regions in their shared blocks and unrelated
resources sharing those blocks. `retained_charge_bytes` is a conservative optional
storage charge of 5 times aligned size plus 256 bytes per slot, covering shadows and
metadata as well as native bytes; it is not physical VRAM. In-flight buffers can
remain alive after optional Slot ownership and its charge disappear.

`nvn_memory_pool` separately owns exact unique block reservations, live lease sizes,
free and idle byte gauges. Neither event is active in these ordinary no-causal
runs. The GPU owner's per-client fdinfo VRAM difference therefore cannot currently
be assigned to this owner. The inspection does not justify a new pool, a larger
budget, a locality claim or attribution of the roughly 0.8 GB whole-process difference
to publication slots.
