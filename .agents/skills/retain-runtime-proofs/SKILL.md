---
name: retain-runtime-proofs
description: "Use when hot paths repeat validation, scan unchanged metadata, copy immutable data or move unexpectedly large values."
---

Trust inputs their owner guarantees are immutable (including dumped game images and sealed shader metadata) — never rehash or revalidate them downstream.

## Keep proofs cheap and flat
- Prefer **flat sorted vectors, chunked arrays, or a single `AtomicBool`/`u64` generation** over `BTreeMap`s, recursive `SharedOwner` graphs, `Weak` closure slabs, or dual shadow indexes.
- Invalidate at the actual mutation boundary using exact owner identity + byte range; remember same-value/ABA writes can still invalidate, whereas read-only replica acquires do not.
- Separate immutable structure (shader source, binding layout, input plan) from mutable execution operands and completion lifetimes. Retain immutable products directly on their owning object (`OnceLock` / direct slot) rather than rebuilding keys in a downstream cache.
- Size caches and amortization intervals (`trim`, weak-pointer sweeping, extent rebuilds) together from real working-set size: enlarging a sharded cache (`4096 → 8192`) without relaxing O(N) write-lock stale-sweep cadence (`64 → 1024`) multiplies lock contention (`Shard::trim +81%`).
- Verify thread-local cache layout changes in `samples.txt`: widening set count (`THREAD_GUEST_INPUTS 256 → 1024`) cut `from_single_slice_reads` by `-31%` and batching per-draw lookups into one `LocalKey::with` borrow saves TLS overhead, whereas replacing an inline 2-way array with a heap `Vec` 4-way scan (`ThreadWindows::single`) regressed `resolve_dynamic`.
- Lend repeated draw windows individually from a content-keyed table into inline scratch and allocate `Arc` only on actual change (replacing pointer-keyed per-draw `Arc<[Window]>` lookups eliminated an `8.8%` inclusive hotspot). Load-check hot `Relaxed` atomic metadata (`checked_revision`, `referenced`) before storing so parallel workers keep read-hit cache lines shared.
- Account for physical vs logical retirement: logical eviction does not free GPU memory while a command buffer is still in flight.
