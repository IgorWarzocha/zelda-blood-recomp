# Imported directory ownership and submission cost

The optional `ZELDA_NVN_DMA_BUF_STORAGE=1` pilot imports immutable graphics
directory pages. Its exact logical-device feature receipt, read-only storage
usage and buffer-device-address requirements remain in
`vk/src/gpu/logical/dma_buf.rs`. The ordinary resident seed path retains its
existing ownership.

## Decline before object creation

`nvn/src/allocation/dma_buf.rs` now acquires the process's original exporter
and reserves its initial live credit before `vkCreateBuffer`. A memoized
exporter failure or full live budget therefore performs no Vulkan object
creation, requirement query, destruction or payload fill. The exporter itself
is opened once; a retained `StorageExporter` carries that admission into the
page producer. The process page size is also retained once.

After the real buffer exists, the original requirement query still decides the
actual allocation size and dedicated-binding requirement. The same credit
grows to cover those pages. The pilot keeps its 16 MiB live limit and minimum
64 KiB charge per allocation, bounding it to at most 256 simultaneous imported
allocations. A larger exact requirement may still decline at this cut. Every
failed preparation releases its credit through the original RAII owner.

The original fd properties are intersected with that buffer's memory-type
requirements. Successful allocation alone transfers fd ownership to Vulkan.
The producer fills zero-initialized private pages, removes its writable map,
exports the exact extent and seals further writes. The returned `PhysicalSlice`
retains its Buffer, Memory and allocation Block. Physical allocation destruction
releases the import credit; logical directory replacement does not.

## Existing directory retention

`host/src/graphics/guest_shaders/resident/publication/windows.rs` already keeps
the imported `PhysicalSlice` alongside the original immutable span directory.
An unchanged directory on the same physical device borrows that original
slice. Replacement keeps old versions alive through the ShaderPacket, Launch,
Program and accepted physical submission that still use them. This pass adds
no second directory cache and preserves original range offsets and backing.

## The actual enqueue join

The existing opt-in trace now distinguishes declared slice uses from Vulkan
objects. It uses the original device `owner` and timeline `batch` throughout.

| Existing event | Owner and added observations |
| --- | --- |
| `nvn_dma_buf_storage_import` | The allocation owner records the original device, VkBuffer, VkDeviceMemory, BDA, logical bytes, allocation bytes, memory-type intersection and dedicated requirement. |
| `nvn_dma_buf_storage_accepted` | After successful native enqueue, the accepted Programs lend their actual imported slices. The event records uses, unique slices/bytes, distinct VkBuffers, distinct VkDeviceMemory objects and physical allocation bytes. |
| `nvn_queue_submit` | The exact `queue_submit2` owner retains its lock/call wall endpoints and adds the actual submit-info, command, wait and signal counts, plus the calling thread's user and kernel CPU deltas. |

`nvn/src/device/submit/imports.rs` performs the existing diagnostic-only resource
walk behind the event gate. Normal enqueue performs no additional resource
scan. Its object sets deduplicate actual handles retained by those Programs;
the live import credit bounds the buffer and allocation sets. They describe
the accepted body's imports, including versions produced before capture began.
They do not claim a count of all kernel BOs in the driver submission.

`vk/src/gpu/game/graphics/retained_device/submit_trace.rs` captures the calling
thread's CPU counters immediately around the original driver call. These
counters have microsecond fields, may have coarser accounting granularity and
include probe overhead. A failed observation is `-1`, not zero. Queue lock wait,
driver wall time and caller CPU remain separate observations. The command and
semaphore counts include the actual auxiliary submission work as well as the
body. Trace output occurs after releasing the original queue lock.

Joining `nvn_dma_buf_storage_accepted` to a successful `nvn_queue_submit` on
`(owner, batch)` supplies imported object pressure and caller CPU for that exact
enqueue. It does not identify where RADV or the kernel spent the time. That
attribution still needs the same run's callchains and matching driver/kernel
sources. An import event without an accepted-body join proves allocation, not
use by that submission.

## Checklist boundary

The source pass removes avoidable creation on declined optional imports and
completes the existing owner-based diagnostics for the Fritchii imported-object
row. Packing compatible immutable directories remains conditional on observed
material object-count cost in the real workload. No such measurement is
available in this cloud checkout. Object count, driver wall time and kernel CPU
alone do not establish a causal benefit from packing.

Validation uses a scoped `cargo check -p nvn --locked`, formatting, diff and
module-size checks. No game, desktop run or synthetic input is used. The user's
desktop run must establish actual pilot admission, imported directory use,
kernel attribution and whether a packing change is warranted.
