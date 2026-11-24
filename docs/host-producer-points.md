# Host observations inside an accepted physical batch

A native CPU read can use an owned producer point before an unrelated physical
suffix retires. The physical submission still owns every original Program,
mapping, allocation and generated-use lease until its normal timeline value.
An observation never advances that timeline or retires those resources.

This first class sits between existing query-free native Programs. It does not
split a Program, alter original guest operations, add a VkSubmitInfo2 chunk, or
move work into another physical queue submission.

## Qualification and fallback

Native capability and the individual observation are separate proofs.

| Boundary | Required proof |
| --- | --- |
| Native implementation | Actual physical driver is MESA_RADV 26.2.5, with matching Mesa driverInfo, GFX1201 device route, a graphics/compute queue family, and little-endian x86-64 host. |
| Host storage | Raw source and prefix snapshot use mapped HOST_VISIBLE and HOST_COHERENT Vulkan memory. The host publication uses the existing separately allocated raw-pool path. |
| Accepted body | No timestamp/sample query work, shared canonical-memory storage import, scene companion, generated command chain, image seed acquisition, interior wait or diagnostic companion changes the original command positions. |
| Producer position | The admitted physical effects cover every nominated byte. Their last touch is their last possible writer, with at least one existing Program after that position. |
| Actual CPU demand | One native read fault produces one page publication with one retained direct fragment. A native store, multiple fragments, SDK sample or ordinary range publication keeps its existing wait. |
| Byte authority | The original HostVisible owner covers the exact PhysicalSlice and matches the original page writer. Commit rechecks that same owner, guard generation and WriteReceipt under the publication and address-space owners. |

The original raw-host mapping is already an allocation-owner receipt:
Block::mapped checks HOST_VISIBLE | HOST_COHERENT and rejects imported storage
before creating it. Submission admission retains and validates that receipt.
Point selection borrows that fact without reading private allocation internals.

Unqualified requests retain the complete physical Submission. The startup
receipt states the selected driver/version/queue and whether points are enabled.
The driver condition is deliberately an exact inspected implementation, not a
claim that every RADV version has the same protocol.

The same writer checks include every retained fused source, selected launch and
private alias bridge. Their physical interval summary is derived once and kept
with the admitted encoding. A demand joins that summary; it does not replay all
Program effects. Conditional actions remain possible writers. Their original
GPU condition and preservation operations still determine the actual bytes.

## Two different owners

| Owner | What it establishes | When storage may be released |
| --- | --- | --- |
| Physical Submission | Complete batch progress and the final batch fault verdict | Original full timeline completion |
| Producer point | Real event state, exact raw host release, immutable prefix fault verdict | Full physical tail, and only after remaining observers drop |
| HostVisible | Current alias interval and its original accepted release owner | An overlapping write, CPU seed, publication or backing retirement revokes its interval |
| DirectPatch | The same HostVisible owner and exact physical source slice | After that original publication attempt completes or is discarded |

Each point owns a fresh event and independent snapshot. Its event is reset before
admission, set once by the device, never host-signalled, and never reused. The
device retains a strong point owner to the physical tail even when every CPU
observer drops early. An observer may retain the already retired point longer.

A point's successful prefix verdict never calls the final Submission verifier.
A later software shader fault therefore cannot replace an earlier point's
verdict. Actual device loss, reset or invalid writes remain fatal hardware-health
conditions, including when a driver reports a completed timeline.

## Vulkan boundary and inspected native protocol

The portable part is deliberately limited. Vulkan permits host event queries
when DEVICE_ONLY is absent. SetEvent2 excludes HOST from both stage masks and
does not itself publish arbitrary device writes to host reads.
The memory-model list orders device-to-host domain operations after visibility;
the general memory-dependency description does not by itself prove that this
domain operation finishes before a subsequent device CLEAR operation.
A dummy fill therefore provides no portable proof and is not recorded.

Primary specification:

- [Memory model: availability, visibility and domain operations](https://docs.vulkan.org/spec/latest/appendices/memorymodel.html)
- [Synchronization and cache control](https://docs.vulkan.org/spec/latest/chapters/synchronization.html)
- [vkCmdSetEvent2](https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdSetEvent2.html)
- [vkGetEventStatus](https://docs.vulkan.org/refpages/latest/refpages/source/vkGetEventStatus.html)

The qualified path records this sequence in one primary command buffer:

1. Acquire the sticky fault bank from ALL_GRAPHICS | COMPUTE_SHADER /
   SHADER_STORAGE_WRITE to COPY / TRANSFER_READ, then copy its original used lanes.
2. Order later shader access to that bank after the copy. Release the independent
   snapshot from COPY / TRANSFER_WRITE to HOST / HOST_READ.
3. Release each exact raw interval from ALL_COMMANDS / MEMORY_WRITE to
   HOST / HOST_READ.
4. Set the host-queryable event with ALL_COMMANDS / MEMORY_WRITE as its source,
   without HOST in either event scope.

The matching Mesa 26.2.5 source establishes the missing native ordering:

- [radv_cmd_buffer.c](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_cmd_buffer.c):
  radv_barrier accumulates source cache flushes. HOST_READ contributes no special
  destination flush here. Expanded shader/transfer write access contributes
  INV_L2. write_event calls radv_emit_cache_flush before signalling, waits for
  relevant CP DMA work, and uses BOTTOM_OF_PIPE_TS with
  SEND_DATA_AFTER_WR_CONFIRM for this ALL_COMMANDS event.
- [radv_cs.c](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_cs.c):
  the GFX12 route turns INV_L2 into GL2 writeback plus invalidate. Its combined
  cache flush emits RELEASE_MEM_PWS followed by ACQUIRE_MEM_PWS before the
  subsequent event write is emitted.
- [ac_cmdbuf_cp.c](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/common/ac_cmdbuf_cp.c):
  the PWS acquire selects the same timestamp-event counter and waits at PFP;
  the release includes the requested GL2 writeback/invalidate. The later event
  uses the confirmed RELEASE_MEM memory write.
- [radv_event.c](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_event.c):
  the host-queryable event has CPU-accessible GTT storage with GL2 bypass.
  GetEventStatus checks device loss and reads the actual event word.
- [radv_physical_device.c](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_physical_device.c)
  and [vk_util.c](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/vulkan/util/vk_util.c):
  actual driver properties identify Mesa and encode its package version.

The CPU queries this one-shot event before reading the coherent mappings. An
acquire fence prevents compiler movement across that query and orders subsequent
reads on the qualified x86 host. An observed-ready atomic also transfers that
observation to another CPU thread. HOST_COHERENT avoids an invalidate call; it
does not replace the device cache release.

There is no Vulkan host wait for an event. The existing interruptible progress
wait retains the real physical tail semaphore and bounds event rechecks to one
millisecond. Neither a timeout nor a host scheduling interrupt establishes GPU
completion. An unset point after an actually observed physical tail is an error.

## Immutable prefix fault verdict

Bank::new initializes the private sticky bank once. Its API assigns immutable
source lanes; it never clears or reuses a live lane. Native packet roots and the
scene owner retain that bank, and its shader writers execute on the original
graphics queue. The image-initialization lane does not receive a bank writer.

The prefix copy's source dependency includes all earlier graphics/compute shader
writes. Its bank read-to-later-shader dependency prevents suffix writes from
racing the copy. The copied destination is separate mapped storage, is armed
before submission, and has no subsequent device writer or host reset. Its
ENABLED/MAGIC check still rejects a missing or invalid copy; zero fault words
alone are not completion.

This snapshot does not enter the reusable whole-submission snapshot pool.
OnceLock publishes its own verdict once, while the point retains the snapshot's
bank, command pool and readback allocation. Later bank faults and final-tail
snapshot reuse cannot alter it.

## CPU stores after an early read

A guest canonical page and its Vulkan raw pool are different storage.
PoolInitialize retains the guest source address, then separately allocates the
NVN pool. Pool::cpu_slice resolves the raw device allocation. Direct publication
copies its exact released bytes into memory's canonical memfd/shared view.

A resumed CPU store changes canonical guest memory and remains subject to native
write watch and CPU generation preservation. It does not write the Vulkan raw
mapping. Coherence::upload captures the original CPU generations into immutable
upload slices. Seed::record and mapped_uploads::encode later issue Copy commands
to the raw destination, preserving the original upload receipt and byte history.

The copy's existing access::entry dependency acquires previous shader, transfer,
index, vertex and indirect readers before a new destination write. These barriers
apply across prior commands in submission order. Later seeding therefore cannot
overwrite bytes still read by the current suffix, including other bytes in the
same canonical page. No allocation lease is treated as a substitute for this
read-to-write dependency. Image ownership, conditional preservation and physical
retirement continue through their original owners. A body that actually consumes
imported readonly graphics storage is unqualified until its separate shared
canonical-memory/COW contract is proved. Availability of the import extension
alone does not disable ordinary independent raw-pool points.

Relevant source owners are host/src/graphics/guest_memory/pool.rs,
coherency/seed.rs, coherency.rs, nvn/src/device/mapped_uploads.rs,
nvn/src/program/stream.rs, nvn/src/hazards/access.rs and
memory/src/host/canonical.rs.

## Remaining classes

The query/report class remains a separate substantial stage. Its native body
currently coalesces report output and query resolution; inserting a marker
between existing Programs cannot release a report that is still deferred inside
the final Program. That work must preserve original query namespace, report/reset
positions, source fault order and physical tail ownership.

The native guard requires UFFD THREAD_ID and EXACT_ADDRESS and preserves the
faulting byte offset, thread and read/write kind. CpuGuardFault contains no
original guest load width or operation identity. Its max_bytes field is a
publication limit. A page's report cohort therefore does not prove how many
bytes the faulting guest load requires. Equally, copying a guessed word and
unguarding the whole page would expose other unready bytes. A narrower native
observer requires an original width/site receipt and a correct page-resume
mechanism, not inference from a nearby instruction.

Guest fences/events, SDK sample observations, partial CPU stores, multiple direct
fragments, generated bodies and additional native implementations retain their
existing complete physical receipts until their own classes are qualified.

## Acceptance evidence

The original game workload must demonstrate all of the following before the
in-batch observation goal is marked complete:

- The actual loaded driver and installed package match the inspected source tag,
  and the startup capability receipt selects the documented GFX/queue route.
- An original native read joins its original page generation, exact physical
  bytes, retained HostVisible identity and writer receipt.
- nvn_host_point_accepted names an actual last producer boundary with useful
  suffix Programs in the same VkSubmitInfo2.
- nvn_native_point_loan joins that accepted point to the original demand.
- nvn_native_point_publish occurs after the canonical copy and guard release
  while physical_complete is false, with the owned prefix verdict successful.
- The accepted batch has no extra physical submission or queue chunk, and
  original operation, fault, CPU history and lease-retirement behavior survives.
- Unsupported requests visibly use their original full-tail path.

Actual game inputs, captures, joins and driver-source hashes stay with the
private validation receipt. No synthetic producer, fabricated event signal or
expected readback value establishes this acceptance.
