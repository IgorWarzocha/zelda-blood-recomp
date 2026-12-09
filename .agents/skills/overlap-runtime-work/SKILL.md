---
name: overlap-runtime-work
description: "Use when independent runtime work is serialised by discovery, locks, waits, batching or delayed progress notifications."
---

Maximize parallel worker utilization and eliminate lock/park stalls between guest threads, `nvn-prep-*`, `nvn-queue-progr`, and `nvn-drop`.

- **Snapshot immutable mappings with `Preparation::admit_mappings()` before fanning out:** passing an unadmitted `Preparation` causes all `nvn-prep-*` workers to contend on `Maps::lock()` (`nvn_preparation_owner_wait`); one `admit_mappings()` per draw chunk makes worker and recorder address lookups lock-free.
- **Scope lock-free event/sync fast paths to the target address:** gating `nvnEventGetValue` on a global `has_open_signals()` flag stalls unrelated guest reads on `owners.gpu` and forces premature tiny batch flushes; check per-address `has_open_signal_for(addr)` after an atomic zero-check.
- **Kill global exclusive locks on hot read paths:** replace `Mutex<VecDeque>` + linear search (like sampler/pipeline caches) with `RwLock<FastHashMap>` (shared read lock on hit) or `OnceLock` slots on the immutable owner.
- **Move CPU preparation and bulk drops off the 1-core recorder:** prepare draws, shader captures, `validate_draw`, and target/rate keys on `nvn-prep-*`, and offload completed chunk/slab drops to `nvn-drop`.
- **Ramp sub-chunk size and avoid short chunk-drain caps:** start with a small first sub-chunk (`4`) for low time-to-first-draw, then ramp (`6 → 8 → 16`) with a high chunk draw cap (`512`) so workers stay continuously fed across long draw runs with minimal `Arc<(Mutex, Condvar)>` and `futex` overhead.
- **Publish ready prefixes at natural boundaries:** flush open batches at RP boundaries or high draw watermarks so an idle GPU is fed without splitting open render passes mid-flight.
- **Trace stalls from `host_park`, `nvn_preparation_owner_wait`, `nvn_cpu_gpu_wait` and `nvn_sdk` intervals (`zelda frames`, by thread role):** distinguish guest waits from queue/lock contention, and bound adaptive guest-word backoff. Parked guest workers are mostly idle; the main guest thread (`host`) waiting is the signal.
- **Preserve fault and lock safety:** release broad locks before slow work, revalidate mutable facts at publication, and preserve exact guest scheduling and first-fault ordering.
