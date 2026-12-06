---
name: overlap-runtime-work
description: "Use when independent runtime work is serialised by discovery, locks, waits, batching or delayed progress notifications."
---

Maximize parallel worker utilization and eliminate lock/park stalls between guest, `nvn-prepare`, `nvn-queue-progr`, and `nvn-record-*` workers.

- **Kill global exclusive locks on hot read paths:** replace `Mutex<VecDeque>` + linear search (like sampler/pipeline caches) with `RwLock<FastHashMap>` (shared read lock on hit) or `OnceLock` slots on the immutable owner.
- **Move CPU preparation off the 1-core critical path onto idle workers:** offload `Plan::build` and independent draw capture/packet work onto `nvn-record-*` in **coarse batches** rather than thousands of tiny per-draw jobs or serial loops on `nvn-prepare`.
- **Keep submit, pre-encoding, and cross-list streaming decoupled:** hand sealed `BatchRecording` directly to the FIFO `nvn-submit` thread (`submit_recording_after_releasing_seeded`) so `drain()`, `compile_deferred()`, `vkQueueSubmit2`, and `retire()` run off `nvn-queue-progr`. Pre-encode eligible chunks inline on `nvn-record-*` (`finish_chunk_inline`), flatten non-retained `Step::Call`s (`boundary_calls = 0`), and share one submission-scoped `OrderedStream` across lists and serial cuts so workers stay fed.
- **Stream ready prefixes eagerly in guest order:** publish completed prefixes without waiting for an entire frame or unrelated job. Never raise `prefix-watermark` (`48 → 256`) or `gpu-idle-kick` (`250 µs / 8 → 2 ms / 32`): holding ready prefixes starves an idle GPU (`GPU util 62.9% → 57.1%`, `nvn_host_park(word=false) +3.7 ms/f`).
- **Balance chunk size and worker count against the serial issuer (8C/16T):** run `RecordingPool` at `cpus.saturating_sub(4).clamp(4, 12)` workers with `ordered_encoding` prioritized (`WorkQueue::required`) and chunk sizing at `CHUNK_TARGET_DRAWS = 64 / CHUNK_MAX_DRAWS = 112` to avoid both straggler tails (`96`+) and serial/RP multiplication (`24`).
- **Trace stalls from `nvn_host_park` and `nvn_native_page_admit`:** distinguish waiting for the guest (`word=false`) vs waiting for queue/fault progress (`word=true`), and bound adaptive guest-word backoff (`150 µs → 300 µs → 1 ms` keeps `word=true` low at `~0.6 ms/f`; starting at `50 µs` triples `native word recheck arms` `59K → 156K`).
- **Preserve fault and lock safety:** release broad locks before slow work, revalidate mutable facts at publication, and preserve exact guest scheduling and first-fault ordering.
