# Present admission and physical ownership

## Bounded admission and transport

Admission and transport share the `vk::MAX_PRESENTS_IN_FLIGHT` bound of four. Each original intent claims one counted credit before admission and retains it through its actual callback or failure. A caller that cannot claim capacity parks without a queue mutation and retries the same admission when a credit returns. Failed qualification or cancelled admission releases its own credit.

The transport has room for every admitted native intent, including the one the host worker is processing. Consequently an admitted source copy cannot block the SDK and guest renderer owners waiting for WSI transport capacity. Capacity is a bound, not a fill threshold. Each ready frame is handed off immediately and the host worker keeps FIFO order and the original present interval.

Only an already acquired guest texture can be presented. Its queue Issue is published with the actual source-copy receipt, which continues to govern texture reuse. A host callback reports only its real display outcome. Overlapping admission grants no swapchain image, completion, fault verdict or displayed frame.

Every accepted frame behind a failed display receives its own failure callback. The worker drains until the original sender closes, covering a handoff already in flight when the error occurs. A disconnected send fails the same frame owner. An unused retained image is destroyed only after its original producer completes. A failed physical verdict retains the allocation and device owner under the existing failed-teardown policy.

## Owners and receipts

- `native_window/queued.rs` owns intent credits. `native_window/mod.rs` retains each acquired texture and its copy Issue.
- `present/host.rs` and `host/worker.rs` carry the copied image, its producer and the display outcome. Present consumes pending graphics waits before its external copy.
- `present/slots.rs` waits on the earliest actual slot ticket when no WSI slot is available. Private present images return to the exact-spec image pool only after their last use.

Join admission, ready source, accepted copy, producer completion and actual display in the same interval. An available credit is neither a free WSI slot nor proof of physical retirement.
