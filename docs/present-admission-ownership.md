# Present admission and physical ownership

## Removed serial handoff

The native window path previously retained one global boolean until the host display callback. A second guest present therefore could not enter its original queue while the earlier host display attempt ran, even when it named another acquired texture and its commands were ready. The host presentation transport independently held only one waiting frame.

Admission and transport now share the existing `vk::MAX_PRESENTS_IN_FLIGHT` bound of four. Each original intent claims one counted credit before admission and retains it through its actual callback or failure. A caller that cannot claim capacity parks without a queue mutation and retries the same admission when a credit returns. Failed qualification or cancelled admission releases its own credit.

The transport has room for every admitted native intent, including the one the host worker is processing. Consequently an admitted source copy cannot block the SDK and guest renderer owners waiting for WSI transport capacity. Capacity is a bound, not a fill threshold. Each ready frame is handed off immediately and the host worker keeps FIFO order and the original present interval.

Only an already acquired guest texture can be presented. Its queue Issue is published with the actual source-copy receipt, which continues to govern texture reuse. A host callback reports only its real display outcome. Overlapping admission grants no swapchain image, completion, fault verdict or displayed frame.

Every accepted frame behind a failed display receives its own failure callback. The worker drains until the original sender closes, covering a handoff already in flight when the error occurs. A disconnected send fails the same frame owner. An unused retained image is destroyed only after its original producer completes. A failed physical verdict retains the allocation and device owner under the existing failed-teardown policy.

## Checklist coverage

| Ideas | Source implementation | Remaining qualification |
| --- | --- | --- |
| Fritchii present admission/image reuse, Echora work before present and completion/reuse | `native_window/queued.rs` owns counted intent credits. `native_window/mod.rs` keeps each acquired texture and its copy Issue. `present/host.rs` and `host/worker.rs` carry the original copied image, producer and outcome. `present/slots.rs` waits for the earliest actual slot ticket. | Join admission, ready source, accepted copy, producer completion and actual displayed result in the same Forest interval. Exercise full capacity, texture reuse, pacing, minimized windows and presentation failure. |
| Echora physical retirement and Fritchii physical retirement without unrelated waits | Existing `nvn/device.rs` separates completed physical ownership from asynchronous host destruction. `guest_commands/schedule/retirement.rs` places pool retirement at the last admitted consumer before later guest waits. `guest_memory/retirement.rs` revokes logical eligibility while submitted owners keep storage alive. Private present images share the existing exact-spec image pool only after their real last use. | Follow buffer, image, descriptor, command and staging incarnations through finalisation and memory pressure. Neither logical removal nor a returned admission credit proves physical retirement. |
| Echora submission ownership | Existing `device/mapped_uploads.rs` retains immutable flush slices before the next native enqueue. `device/submit/enqueue.rs` carries actual waits, upload commands and receipts through acceptance. Present consumes pending graphics waits before its external copy. | Attribute remaining visibility-only submissions, exact flush bytes and accepted receipts under the real workload. |
| Echora capacity/backpressure and Fritchii producer capacity | Existing `native_backend/submission/credits.rs` protects each queue incarnation's preparation head. Shared successors respond to headroom and retain FIFO tickets. `program/preparation` promotes required producers ahead of speculation. Command slots and present sources retain separate physical lifetimes. This change removes the independent one-present admission/transport bottleneck. | Exercise a blocked consumer with a ready releasing producer under actual recording, upload and submission pressure. Join original owner identities to admission, device acceptance and resume. |

The source build validates interfaces and ownership plumbing. The checklist rows remain open for Igor's original-game run. No desktop run, FPS result or whole-game acceptance is claimed by this change.
