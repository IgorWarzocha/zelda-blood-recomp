---
name: overlap-runtime-work
description: "Use when independent runtime work is serialised by discovery, locks, waits, batching or delayed progress notifications."
---

Maximize parallel worker utilization and eliminate lock/park stalls between guest, `nvn-prepare`, `nvn-queue-progr`, and `nvn-record-*` workers.

- **Kill global exclusive locks on hot read paths:** replace `Mutex<VecDeque>` + linear search (like sampler/pipeline caches) with `RwLock<FastHashMap>` (shared read lock on hit) or `OnceLock` slots on the immutable owner.
- **Move CPU preparation off the 1-core critical path onto idle workers:** offload `Plan::build` and independent draw capture/packet work onto `nvn-record-*` in **coarse batches** rather than thousands of tiny per-draw jobs or serial loops on `nvn-prepare`.
- **Stream ready prefixes in guest order:** publish completed prefixes without waiting for an entire frame or unrelated job; combine ready work at submission.
- **Trace stalls from `nvn_host_park` and `nvn_native_page_admit`:** distinguish waiting for the guest (`word=false`) vs waiting for queue/fault progress (`word=true`), and remove the producer lock or fault amplification causing the wait.
- **Preserve fault and lock safety:** release broad locks before slow work, revalidate mutable facts at publication, and preserve exact guest scheduling and first-fault ordering.
