---
name: overlap-runtime-work
description: "Use when independent runtime work is serialised by discovery, locks, waits, batching or delayed progress notifications."
---

Maximize parallel worker utilization and eliminate lock/park stalls between guest, `nvn-prepare`, `nvn-queue-progr`, and `nvn-record-*` workers.

- **Kill global exclusive locks on hot read paths:** replace `Mutex<VecDeque>` + linear search (like sampler/pipeline caches) with `RwLock<FastHashMap>` (shared read lock on hit) or `OnceLock` slots on the immutable owner.
- **Move CPU preparation off the 1-core critical path onto idle workers:** offload `Plan::build` and independent draw capture/packet work onto `nvn-record-*` in **coarse batches** rather than thousands of tiny per-draw jobs or serial loops on `nvn-prepare`.
- **Keep submit, pre-encoding, and cross-list streaming decoupled:** hand sealed `BatchRecording` directly to the FIFO `nvn-submit` thread (`submit_recording_after_releasing_seeded`) so `drain()`, `compile_deferred()`, `vkQueueSubmit2`, and `retire()` run off `nvn-queue-progr`. Pre-encode eligible chunks inline on `nvn-record-*` (`finish_chunk_inline`), flatten non-retained `Step::Call`s, and share one submission-scoped `OrderedStream` across lists and serial cuts so workers stay fed.
- **Stream ready prefixes eagerly in guest order:** publish completed prefixes without waiting for an entire frame or unrelated job. Keep `prefix-watermark` and `gpu-idle-kick` tight so holding ready prefixes never starves an idle GPU.
- **Balance chunk size and worker count against the serial issuer:** keep `ordered_encoding` prioritized (`WorkQueue::required`) on `RecordingPool` and size chunks to avoid both oversized straggler tails (head-of-line blocking `nvn-queue-progr`) and undersized serial/render-pass multiplication.
- **Trace stalls from `nvn_host_park` and `nvn_native_page_admit`:** distinguish waiting for the guest (`word=false`) vs waiting for queue/fault progress (`word=true`), and bound adaptive guest-word backoff (too-short initial polls multiply recheck churn without cutting real stalls).
- **Preserve fault and lock safety:** release broad locks before slow work, revalidate mutable facts at publication, and preserve exact guest scheduling and first-fault ordering.
