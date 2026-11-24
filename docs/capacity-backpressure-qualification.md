# Capacity and producer backpressure

PR #338 covers Echora's Capacity and backpressure and Fritchii's Capacity needed by the producer together. This is a source-level implementation and audit, not a measured FPS result. Neither checklist item is accepted until the original workload demonstrates the integrated behaviour.

## Capacity ownership

| Owner | Disposition |
| --- | --- |
| Host submission admission | One protected preparation head per outstanding queue incarnation; 256 additional shared jobs. Park without admission, metadata or device ownership. Preserve waiter order for each incarnation and consume the ticket only under the original admission boundary. Credit retirement is not physical retirement. |
| Retained recording, metadata and upload jobs | Use one 2048-credit speculative budget. A program formerly bypassed this budget; it now retains its unstarted job in the original receipt when exhausted. Promote the exact queued producer or enqueue the exact deferred producer when required by a consumer. No duplicate jobs or additional worker cohort. Required work runs ahead of speculation; synchronous metadata retains its existing inline fallback where appropriate. |
| Native command storage | Reuse each returned command buffer only after its own retirement. On a local lane miss, borrow a wholly idle, exclusively owned command pool from another lane before allocating a new pool. No wait on a donor or on a global submission frontier. The 4096 idle-slot bound remains an idle cache limit, not an in-flight limit. |
| Physical submission | Preserve the accepted receipt and last-consumer retirement path. Native pending submissions are not a fixed-depth fence ring. Ready prefixes continue to issue before a missing dependency or a grouping boundary; the 512-program and 1024-prefix batching limits are not fill targets. Exact event dependency publication is the sibling lane, not reimplemented here. |
| Presentation | Reuse a free slot only after its own completion receipt. If all four slots are busy, wait for the earliest outstanding ticket, not the rotating cursor. Existing guest present acknowledgement and temporal scene history ownership are retained. Multi-present overlap/pacing belongs to the separate present-admission item; do not raise its cap without evidence. |
| Upload backing | On growth misses, sample driver local-memory budget and host/cgroup headroom, cached for up to 250 ms as a reclamation hint. Under pressure discard only arena-owned current/retired pages and allocator-idle blocks. Live spans keep their original backing. |
| Descriptor and buffer storage | On cache growth misses use the same pressure signals to discard completed idle bins and unleased warm slabs, including descriptor storage. Preserve all live leases and their weak indices. Do not wait for a live consumer or interpret logical eviction as physical reclamation. |
| Retained products and metadata | Existing retained-product budgets, retirement receipts and cache ownership remain authoritative. Required preparation is no longer queued behind arbitrary speculative recording backlog. Do not enlarge a cache solely because it reaches its configured size. |

Fritchii's [slot reuse change](https://github.com/zortos293/Lichii/commit/64db019ece) removes reuse waits against unrelated fences. Here native command pool slots already have individual retirement ownership; presentation uses a single timeline and can select the earliest outstanding slot. Preserve these native lifetime distinctions rather than copying the reference's ring shape.

## Evidence for retained bounds

The existing resident-work captures in [capacity-native](../build/diagnostics/20261122-resident-work-execution/capacity-native.json) and [capacity-preparation](../build/diagnostics/20261122-resident-work-execution/capacity-preparation.json) show that the earlier draw window expansion from 32 to 128 eliminated the observed capacity waits (10 to zero, peak occupancy 50). They do not justify another increase. The retained material cache evidence also does not establish a useful larger cache: size is not a reuse benefit by itself. See the original [evidence](../build/diagnostics/20261122-resident-work-execution/evidence.json). The protected admission head is additional capacity only where an independent queue needs progress, not a blanket increase in every limit.

## Integrated acceptance

Use the original Forest workload, including the previously observed cross-queue blocked consumer cohort. Compare the same route, frame and original queue identities; no synthetic workload substitutes for this gate.

- Join `nvn_submit_credit` grants, parks and releases with `nvn_submit_admitted` and `nvn_preparation_owner_wait`. Under shared saturation, a newly eligible independent head can admit. Same-incarnation waiters cannot be overtaken. A parked waiter cannot retain a broad owner.
- Join `nvn_recording_required`, `nvn_recording_queue_capacity`, `nvn_recording_ready` and existing metadata/upload ready spans. Confirm the original required producer progresses despite speculative backlog, no duplicate producer execution, and no publication of unfinished data. Check orderly teardown.
- Join command storage allocation/borrow/lend/reset counters and actual physical retirement receipts. Confirm no command pool moves with live slots, no new global wait, and no increase in allocation churn. Check `present_slot_wait` only when every slot is occupied and compare the selected ticket to actual completion.
- Join `nvn_upload_pressure` and `vk_buffer_pool_pressure` with existing upload/storage/allocator counters and measured host/device headroom. Check reclaimed idle bytes, live lease preservation, allocation failures, and completed work, not just cache sizes. Check under ordinary play as well as pressure.
- Confirm ready prefixes continue publishing without waiting to fill capacity; original event/queue ordering and image/descriptor/backing lifetime remain intact. Compare original producer-to-consumer delay, occupancy and end-to-end frame throughput.
- If a route never reaches saturation or memory pressure, absence of a wait/reclaim is not evidence that the new route ran. Identify the unobserved route rather than marking it passed.

## Validation boundary

Cloud-only GitHub source edits and inspection; no local desktop, Vulkan device, game execution, compiler or rustfmt available. The real build and original-workload evidence remain required. Cached budget samples are not guarantees of future driver capacity. This PR makes no claim of measured speedup, complete game validation or that no further workload-specific bottleneck can exist.
