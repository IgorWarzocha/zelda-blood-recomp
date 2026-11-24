# Host observations inside an accepted physical batch

This document describes the original #331 prototype. Its own game captures
did not show early release. [PR #337's integrated report path](exact-event-dependencies.md)
is the current implementation and carries the positive original-game evidence.

> Integration update: PR #337 incorporates this implementation and #333's complete report fragments. It extends the qualified native marker path with portable timeline completion points, carries observations through actual SDK/predicate reads and multi-fragment page publications, and splits coalesced release intervals at original producer boundaries. The historical qualification notes below apply to the earlier implementation, not a build or performance result for the combined branch. See [exact event dependencies](exact-event-dependencies.md).

A native CPU read can use an owned producer point before an unrelated physical
suffix retires. The physical submission still owns every original Program,
mapping, allocation and generated-use lease until its normal timeline value.
An observation never advances that timeline or retires those resources.

The ordinary class sits between existing query-free native Programs. The
demanded-report class can also cut an ordinary Program after its original report
resolver has written a complete previously blocked publication fragment. Both
classes keep original guest operations and one VkSubmitInfo2. No work moves into
a separate physical queue submission.

A compiled path is not early-publication acceptance. The original game must
exercise the exact report class and publish before its physical tail. Existing
native-point coverage has not yet established that result.

## Qualification and fallback

Native capability and the individual observation are separate proofs.

| Boundary | Required proof |
| --- | --- |
| Native implementation | Actual physical driver is MESA_RADV 26.2.5, with matching Mesa driverInfo, GFX1201 device route, a graphics/compute queue family, and little-endian Linux x86-64 host. |
| Host storage | Raw source and prefix snapshot use mapped HOST_VISIBLE and HOST_COHERENT Vulkan memory. The host publication uses the existing separately allocated raw-pool path. |
| Accepted body | Shared canonical-memory storage imports, scene work, generated command chains, image seed acquisitions, interior waits and diagnostic companions keep their existing full-tail path. The ordinary class remains query-free. |
| Ordinary producer position | The admitted physical effects cover every nominated byte. Their last touch is their last possible writer, with at least one existing Program after that position. |
| Report producer position | A complete blocked publication interval is covered by original report outputs. Their final actual writers are reports, no later bound operation or alias touches those bytes, and the recorded cut leaves original commands after it. The final proof uses actual physical Programs after query-ledger companions are inserted. |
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

### CPU mapping types and load ordering

HOST_COHERENT is not a CPU cache-type or load-order guarantee. The inspected
Linux path admits different mappings:

| Storage | RADV allocation and Linux mapping |
| --- | --- |
| Host event | GTT with CPU_ACCESS and GL2_BYPASS, without GTT_WC. The native AMDGPU TTM path selects cached system pages, giving a WB event load. GL2_BYPASS describes the GPU cache, not CPU PAT. |
| Prefix readback | Buffer::readback prefers HOST_CACHED GTT, which selects cached/WB pages. Its accepted coherent fallback can select WC GTT or CPU-visible VRAM. |
| Raw pool | CPU-visible local memory or coherent system fallback. GTT_WC becomes CPU_GTT_USWC and TTM write-combined pages; the ordinary discrete VRAM manager also selects write-combined bus mappings. |

radv_amdgpu_winsys_bo_map uses DRM_AMDGPU_GEM_MMAP followed by MAP_SHARED mmap
on the inspected native path. ttm_bo_vm_fault_reserved calls ttm_io_prot,
which takes the original TT or bus caching mode. ttm_prot_from_caching leaves
cached pages unchanged and applies pgprot_writecombine to WC pages. The installed
Linux configuration has X86_PAT and MTRR enabled. The protocol does not infer a
payload's CPU cache type from its Vulkan coherent bit or depend on all payloads
being WB.

AMD64 APM Volume 2, section 7.4.2 and Table 7-3, permits a later WC load to pass
an earlier WB load and specifies LFENCE for that pair. A Rust acquire fence alone
is compiler ordering on this x86 route. Linux's x86 barrier header likewise uses
LFENCE for its mandatory read barrier and compiler ordering for ordinary SMP
load-acquire. Intel SDM Volume 2A's LFENCE entry also specifies load ordering for
weak memory types.

Every successful Point::completed path now executes the Rust acquire fence and
an explicit x86 LFENCE before reading the snapshot or lending raw-byte readiness.
That includes the cached observed-ready path: another CPU's WB acquire load of
the published flag must also precede its possible WC payload loads. The
observed-ready Release/Acquire pair retains the CPU-thread handoff. This is a
load-order barrier, not a CPU cache flush, a GPU-completion substitute, or a claim
about speculative cache-prefetch timing. HOST_COHERENT and the preceding native
device release remain necessary.

Mapping and CPU-order sources:

- [Mesa 26.2.5 radv_amdgpu_bo.c](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/winsys/amdgpu/radv_amdgpu_bo.c)
  and [radv_device_memory.c](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_device_memory.c).
- [Linux zen 7.2.11 AMDGPU TTM](https://github.com/zen-kernel/zen-kernel/blob/v7.2.11-zen1/drivers/gpu/drm/amd/amdgpu/amdgpu_ttm.c),
  [VRAM manager](https://github.com/zen-kernel/zen-kernel/blob/v7.2.11-zen1/drivers/gpu/drm/amd/amdgpu/amdgpu_vram_mgr.c),
  [TTM mapping](https://github.com/zen-kernel/zen-kernel/blob/v7.2.11-zen1/drivers/gpu/drm/ttm/ttm_bo_util.c),
  and [x86 barriers](https://github.com/zen-kernel/zen-kernel/blob/v7.2.11-zen1/arch/x86/include/asm/barrier.h).
- [AMD64 APM Volume 2, revision 3.39 (October 2022), section 7.4.2/Table 7-3, page 202](https://www.cs.wm.edu/~smherwig/readings/manuals/amd/sdm/amd64_arch_programmers_manual-vol2-system_programming.pdf)
  (retained mirror of the AMD-authored manual).
- [Intel SDM Volume 2A, revision 093, LFENCE](https://cdrdv2-public.intel.com/929353/253666-093-sdm-vol-2a.pdf)
  and [Rust 1.100 _mm_lfence](https://doc.rust-lang.org/1.100.0/core/arch/x86_64/fn._mm_lfence.html).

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

## Demanded query and report cuts

A native fault can require more bytes than one report writes. The scheduling
hint therefore retains the complete admitted DirectPatch interval. Its CPU start
is the original faulting page plus DirectPatch.at, and its size is the original
physical slice size. It is not a guessed guest load width.

Only a real single-page, single-fragment native READ whose existing readiness
check returns Waiting records this hint. The demand owner keeps one latest
blocked interval per pool incarnation and page. A weak page token and weak demand
owner let the delayed readiness check update that same entry. Pool retirement
removes the entry before backing retirement. A delayed check cannot recreate it
or retain the physical Pool.

The existing observed-byte bitmap still selects ordinary final raw releases.
Report scheduling uses the complete blocked interval separately. Capture lends
that interval only when a current retained Plan write covers it in full. It
does not clip a large publication into one hint per report.

Source sealing records each original aligned 16-byte report output in an
allocation-owned offset index. A current demand visits only overlapping report
cells. Missing cells decline the nomination. Complete coverage selects the last
report operation covering the required interval. The encoding cache key retains
the original source anchor, offset, length and final operation alongside the
existing material selection. The immutable Source retains the allocation owner.
Neither a historical virtual address nor a live registry rescan supplies that
identity.

An interval containing 42 adjacent reports therefore nominates one boundary
after the last covering report. If that boundary has no original suffix, it is
declined. A partial report union is also declined. The number of reports in a
containing batch cannot establish report attribution.

Recording expands the actual selected launches, alias bridges and fused sources
once. Its reverse qualification derives final report-writer coverage and checks
every later touch. An intervening non-report overwrite removes its bytes from
that coverage. A surviving cut closes compare batching so a later private
comparison cannot move its effects before the observation.

At the selected original report operation, Pending.flush resolves the original
queued reports, reductions and resets in their original order. The same sample
Recording continues into the next physical command buffer. Its issued query
slots are reset only at their existing first segment, and original WAIT copies
consume the same query leases. Timestamp samples remain at original operation
positions, with the accepted batch's existing calibration epoch. The new boundary
does not create a fresh counter, query namespace, timestamp source or reset.

The query-copy dependency remains the original
[vkCmdCopyQueryPoolResults](https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdCopyQueryPoolResults.html)
WAIT operation and its existing transfer-to-compute dependency. No host poll,
synthetic completion signal or guessed result substitutes for those copies.

Generated tape selection remains authoritative. A selected tape ignores these
hints, and ordinary recording declines report cuts when generated islands, gates,
scene work or shared canonical-memory imports are present. Nested linked
products and incomplete source coverage also retain their existing route.

After the sample ledger inserts its original reduction companions, submission
checks the exact current raw release against the recorded whole interval. It
also checks all later physical Programs. Only then does it insert the existing
one-shot prefix snapshot and event after the exact retained command ordinal.
The final HostRaw companion is excluded from useful-suffix evidence. Every
Program command slot, descriptor, query lease, report table, epoch and allocation
still retires at the original complete Submission.

## Remaining classes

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
- nvn_host_point_accepted names the actual physical Program and command
  ordinal, with useful suffix commands in the same VkSubmitInfo2. Nonzero
  report_bytes identifies bytes proved to have original report writers.
- nvn_native_point_loan joins that accepted point to the complete admitted
  publication_start and byte count. It does not infer the guest load width.
- nvn_native_point_publish occurs after the canonical copy and guard release
  while physical_complete is false, with the owned prefix verdict successful.
- The accepted batch has no extra physical submission or queue chunk, and
  original operation, fault, CPU history and lease-retirement behavior survives.
- Unsupported requests visibly use their original full-tail path.

nvn_host_point_ready records the first successful existing consumer readiness
check. Its ready_ns is sampled after the prefix verdict is verified and before
the observed-ready flag is published. It adds no completion poll. This is the
time of CPU confirmation, not an inferred GPU execution timestamp. Comparing it
with the matching publication can expose later host ownership delay without
attributing that delay to the GPU.

Actual game inputs, captures, joins and driver-source hashes stay with the
private validation receipt. No synthetic producer, fabricated event signal or
expected readback value establishes this acceptance.
