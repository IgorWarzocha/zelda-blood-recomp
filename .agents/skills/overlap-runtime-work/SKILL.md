---
name: overlap-runtime-work
description: "Use when independent runtime work is serialised by discovery, locks, waits, batching or delayed progress notifications."
---

Maximize parallel worker utilization and eliminate lock/park stalls between guest, `nvn-prepare`, `nvn-queue-progr`, and `nvn-record-*` workers.

- **Kill global exclusive locks on hot read paths:** replace `Mutex<VecDeque>` + linear search (like sampler/pipeline caches) with `RwLock<FastHashMap>` (shared read lock on hit) or `OnceLock` slots on the immutable owner.
- **Move CPU preparation off the 1-core critical path onto idle workers:** offload `Plan::build` and independent draw capture/packet work onto `nvn-record-*` in **coarse batches** rather than thousands of tiny per-draw jobs or serial loops on `nvn-prepare`.
- **Eliminate serial chokepoints in the middle of parallel pipelines:** avoid `parallel command_chunk → serial nvn-queue-progr → re-queued parallel ordered_encoding → blocking submit`. Decouple/overlap Vulkan submission off `nvn-queue-progr`, pre-encode ready chunks in parallel where safe, and overlap independent command lists instead of draining List A's straggler tail before starting List B.
- **Stream ready prefixes eagerly in guest order:** publish completed prefixes without waiting for an entire frame or unrelated job. Never raise `prefix-watermark` (`48 → 256`) or `gpu-idle-kick` (`250 µs / 8 → 2 ms / 32`): holding ready prefixes starves an idle GPU (`GPU util 62.9% → 57.1%`, `nvn_host_park(word=false) +3.7 ms/f`).
- **Balance chunk size and worker count against the serial issuer (8C/16T):** oversized chunks (`96` draws) create `10 ms` stragglers that head-of-line block `nvn-queue-progr`, while shrinking chunks (`96 → 24`) multiplies serial chunks (`134 → 213/f`) and pushes serial `nvn_queue_owner` (`34.6 → 38.8 ms/f`) and RP cuts (`125 → 140/f`) up. Scale chunk size and `nvn-record-*` concurrency together only after cutting per-chunk serial issuer cost.
- **Trace stalls from `nvn_host_park` and `nvn_native_page_admit`:** distinguish waiting for the guest (`word=false`) vs waiting for queue/fault progress (`word=true`), and bound adaptive guest-word backoff (`150 µs → 300 µs → 1 ms` keeps `word=true` low at `~0.6 ms/f`; starting at `50 µs` triples `native word recheck arms` `59K → 156K`).
- **Preserve fault and lock safety:** release broad locks before slow work, revalidate mutable facts at publication, and preserve exact guest scheduling and first-fault ordering.
