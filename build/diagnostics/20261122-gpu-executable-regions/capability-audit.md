# GPU capability and queue audit, 22 November 2026

## Scope and evidence

The desktop device is an AMD Radeon RX 9070 XT, RADV GFX1201, Mesa 26.2.5-arch1.1, exposing Vulkan 1.4.354. Physical capabilities below were observed with the desktop `vulkaninfo`. Enablement and routing were inspected in the desktop repository, including the generated-region change set. The baseline startup receipt is `20261122T220018.658538Z-performance/game.err`, lines 92 to 131. Real execution, visual correctness and FPS belong to the coordinated game captures. A supported feature or a recorded command is not performance evidence.

The main finding is specific: the application does not create an async-compute queue despite four advertised slots, and previously did not carry retained draw plans into generated GPU execution. This does not establish that hardware compute engines or shader cores are idle. Graphics commands already launch work on the shared shader cores, and RADV can internally use multiple hardware queues for one application submission.

## Physical support, enabled contract and actual path

| Capability | Observed support | Enabled or implemented path |
| --- | --- | --- |
| EXT device generated commands | Supported. Maximum 1,048,576 sequences, 128 tokens, 2,048-byte stride, token offset 2,047. Draw, indexed draw, task/mesh and push-data execution supported. | This change set explicitly enables DGC, retains layouts, leases argument/preprocess storage and records compatible runs. The original path remains for incompatible state or dependencies. |
| DGC execution-set switching | Pipeline-binding and shader-binding stage masks contain COMPUTE only. | Graphics regions must keep the installed graphics pipeline. The extension name alone does not authorise graphics pipeline switching. |
| Descriptor heap and BDA | Both supported. | Main native graphics already use resident heap storage and 64-bit address roots. DGC PUSH_DATA records carry the existing root ABI, avoiding a compiler ABI replacement. |
| Indirect draws and shader draw parameters | Multi-draw indirect, indirect count, first-instance and shader draw parameters supported. | Device policy enables available features. The compiler already uses BaseInstance to preserve zero-based guest InstanceId. Existing indirect driver-bank patches still require separate per-consumer ownership. |
| Mesh/task, FP16, subgroup control and matrix support | Supported. | Startup confirms native mesh/task, packed FP16, wave32 qualification and cooperative matrix enablement. Native mesh draw and FSR compute recording paths exist. Enablement does not prove every shader uses every unit or instruction family. |
| ASTC texture formats | Native ASTC LDR unsupported on this GPU. | `nvn/src/astc` already decodes ASTC on the GPU. Guest storage remains compressed. This is not a CPU decoder waiting for a feature toggle. |
| Sparse buffer residency and aliasing | Supported, with strict nonresident behaviour. | Core supported features are enabled. An older GameRenderer sparse-buffer facility exists, but the current host/nvn path has no caller of `create_sparse_buffer`. |
| Maintenance9 | Supported. Default absent vertex attribute is 0000. Optimal-image transfer family masks are all `0xffffffff`. | Not enabled in the inspected path. The vertex default does not prove a guest 0001 default. Its ownership conveniences also exclude attachment-capable optimal images. |

DGC layout execution supports vertex, tessellation control/evaluation, geometry, fragment, compute, all exposed ray stages, task and mesh. That broad execution mask is distinct from the two compute-only execution-set binding masks.

## What a retained DGC region actually retains

The region keeps an exact token layout and compatible installed pipeline. Input records contain descriptor-heap push data, vertex/index views and draw arguments. A 16-byte stream prefix holds the current sequence count and a stable predicate word, allowing a retained primary command to execute a different count within its capacity. When conditional rendering applies, an ordered GPU copy publishes the current predicate before the body reads that stable word. Changed records and the count are written through coherent mapped storage.

The physical argument and preprocess addresses belong to an exclusive slot until its consuming submission retires. Native templates use weak resource identities and current invocations retain the actual resource owners. A matching template is preferred when choosing an idle slot. An unmatched completed template is preserved when budget headroom can retain another variant, preventing alternating fixed states from repeatedly destroying each other. Idle arguments, shadows, preprocess storage and estimated native storage share a 64 MiB budget across layouts. Pending work is governed by its physical completion, not cache eviction.

Each compatible region owns a retained primary draw body inside its original Program's ordered command chain. Fresh segments preserve current resource admission, reports, timestamps and copies. A Program with R retained bodies currently has R+1 fresh segments, so its primary-command count is 2R+1. This preserves execution order without extra queue submissions, but increases command-buffer overhead.

Each body retains an independent physical query slot. Current semantic query/result leases still pass through the original ledger, which consumes a preceding result before the reused body resets its slot. GPU completion alone does not establish that a result has been consumed. Query lifetime does not retain Context through a cache cycle. The final normal capture exercised 1,781 body reuses and 48 recordings across 1,829 regions, with zero identity mismatches. Those regions covered 8,030 of 53,838 candidate draws. Its selected window did not exercise predicate copies. See [combined evidence](evidence.json) for the matched FPS, command-count cost and validation limits.

Vulkan requires primary command buffers and forbids SIMULTANEOUS_USE for generated execution. Sequential reuse is possible. Tokens invalidate the state they write, so later ordinary draws must restore affected bindings and push data. Vertex tokens require dynamic vertex binding stride. Same-address conditional rendering is supported. Real alias, write/read, query and rendering boundaries remain authoritative. Implicit preprocessing synchronises its internal work with execution. These constraints come from the [generated-command specification](https://docs.vulkan.org/spec/latest/chapters/device_generated_commands/generatedcommands.html) and [execution reference](https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdExecuteGeneratedCommandsEXT.html).

## Queue support and current routing

| Physical family | Queue count | Flags | Application use |
| --- | ---: | --- | --- |
| 0 | 1 | Graphics, compute, transfer, sparse binding | Native work and host presentation use this queue. |
| 1 | 4 | Compute, transfer, sparse binding | No application queue created. |
| 2 | 1 | Video decode | No renderer use. |
| 3 | 1 | Video encode | No renderer use. |
| 4 | 1 | Sparse binding only | No application queue created. |

No transfer-only queue was exposed in the queried configuration. RADV documents dedicated SDMA transfer queue exposure as disabled by default. Nothing in this audit changes driver configuration.

`vk/src/gpu/adapter.rs::present_family` selects a graphics+compute family. `vk/src/gpu/logical.rs` supplies one queue-create record for that family. `logical/queues.rs` requests at most two queues from the same family, so the physical count of one makes the host queue identical to the native queue. This is also reported by startup.

`nvn/src/context.rs` takes that family/queue from RetainedDevice. `nvn/src/device.rs::enqueue` calls RetainedDevice::submit, which submits to its one logical queue. ASTC decode and scene reconstruction are recorded into normal native programmes by `program/encode.rs`. `astc/workspace.rs` issues compute dispatches. `scene/record.rs` records capture/reconstruction, and `vk/src/gpu/game/scene/shared.rs::resolve` records motion reconstruction and FSR into the supplied command buffer. The latter explicitly requires ordered capture/resolve on the same queue.

Host presentation has a separate command pool, timeline and CPU owner, but shares family 0 and its sole physical application queue. Its current blit and overlay route uses graphics commands. A present-capable compute family is not enough to move that renderer unchanged.

## Dependency-safe overlap candidates

These are implementation candidates inferred from source ownership, not measured improvements.

1. **Fresh texture upload and ASTC decode.** An immutable compressed upload and a new destination can be prepared independently of unrelated draws. The first graphics consumer can wait on the produced image. The existing decoder has one shared pixel scratch workspace per device, so it needs an exclusive compute owner or completed-slot leases before parallel scheduling. GPU-written source ranges and guest aliases must retain their actual producer dependencies. Existing decode barriers use ALL_COMMANDS for source/image access. Narrowing those scopes where the retained source proves no prior device writer may expose useful same-queue overlap before adding another submission owner.
2. **FSR and other private postprocessing beside independent graphics.** Reconstruction has concrete HDR/depth producers, a private output and temporal history. It could overlap graphics that does not consume or overwrite those resources. Capture, history mutation and final output consumption must preserve their existing epoch and completion receipts. The current shared recorder explicitly assumes one ordered queue. Moving it is a queue-ownership change, not a dispatch flag. Frame N postprocessing versus independent frame N+1 work is a candidate only where separate live versions and guest dependencies prove that overlap.
3. **Larger independent compute runs.** Existing exact buffer/image effects can identify candidates, but any hidden scratch or history owner must join the dependency model. Start with one additional compute queue and substantial runs. Four advertised queues are not four extra shader arrays. AMD advises matching complementary bottlenecks and notes that small dispatches often suit ordinary pipelining better than additional queue synchronisation.

Cross-family work needs actual semaphore dependencies, ownership handling and completion-based retirement. Current images use EXCLUSIVE sharing and barriers commonly use QUEUE_FAMILY_IGNORED, consistent with one-family operation. Maintenance9 can remove explicit ownership transfers for buffers and some nonattachment images, but it does not remove memory dependencies. It also changes 2D-array-compatible 3D barrier slice semantics, so enabling it requires a separate scope audit. Attachment images still require explicit ownership handling even with the observed all-family masks. See [sharing mode semantics](https://docs.vulkan.org/refpages/latest/refpages/source/VkSharingMode.html) and [maintenance9](https://docs.vulkan.org/refpages/latest/refpages/source/VK_KHR_maintenance9.html).

## Bounded sparse opportunity

A stable sparse GPU virtual address space could reduce relocation and some address-directory work. However, `host/src/graphics/guest_shaders/roots.rs` constructs admitted intervals carrying bounds, read/write permission, mapping incarnation and sparse-hole semantics. Hardware page residency alone does not establish those per-consumer permissions. Replacing this requires an ownership model for guest aliases, remapping, queued writes and physical retirement. It is not the strongest next enablement-only change, especially under existing memory pressure. Retained current mappings and changed-input updates are the immediate work.

## Interpreting engines and power

A graphics pipeline is shader code plus fixed/dynamic rendering state, not a Task Manager engine. Microsoft explains that 3D and compute engine graphs can refer to shared unified cores. AMD likewise describes shared registers, LDS, caches and bandwidth across concurrent queues. More queues can expose useful overlap, but do not create more arithmetic hardware. Low power can be consistent with command starvation or other stalls, and is not proof that video or compute engines need artificial work.

The useful acceptance measures are displayed forest FPS, GPU-active intervals and gaps, native programmes recorded versus reused, generated sequences per region, changed input bytes, queue overlap and retained bytes. This audit predicts no FPS gain from capability names alone.

## Primary references

- [AMD RDNA performance guide](https://gpuopen.com/learn/rdna-performance-guide/): same-queue pipelining, async-compute placement and DMA guidance.
- [AMD concurrent execution with asynchronous queues](https://gpuopen.com/learn/concurrent-execution-asynchronous-queues/): shared resources, dependency costs and complementary workloads.
- [Mesa RADV documentation](https://docs.mesa3d.org/drivers/radv.html): application commands, command streams, GFX/ACE/SDMA and queue configuration.
- [Microsoft Task Manager GPU engines](https://devblogs.microsoft.com/directx/gpus-in-the-task-manager/): engine graphs versus shared cores.
- [Vulkan generated command information](https://docs.vulkan.org/refpages/latest/refpages/source/VkGeneratedCommandsInfoEXT.html): sequence-count address, capacity and buffer requirements.
- [Vulkan descriptor-heap generated tokens](https://docs.vulkan.org/refpages/latest/refpages/source/VkIndirectCommandsLayoutTokenEXT.html): PUSH_DATA interoperability.
- [Vulkan maintenance9 proposal](https://docs.vulkan.org/features/latest/features/proposals/VK_KHR_maintenance9.html): absent-attribute property and ownership facilities.
