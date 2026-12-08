---
name: retain-runtime-proofs
description: "Use when hot paths repeat validation, scan unchanged metadata, copy immutable data or move unexpectedly large values."
---

Trust inputs their owner guarantees are immutable (including dumped game images and sealed shader metadata) — never rehash or revalidate them downstream.

## Keep proofs cheap and flat
- Prefer **flat sorted vectors, chunked arrays, or a single `AtomicBool`/`u64` generation** over `BTreeMap`s, recursive `SharedOwner` graphs, `Weak` closure slabs, or dual shadow indexes.
- Invalidate at the actual mutation boundary using exact owner identity + byte range; remember same-value/ABA writes can still invalidate, whereas read-only replica acquires do not.
- Separate immutable structure (shader source, binding layout, input plan) from mutable execution operands and completion lifetimes. Retain immutable products directly on their owning object (`OnceLock` / direct slot) rather than rebuilding keys in a downstream cache.
- Size caches and amortization intervals (`trim`, weak-pointer sweeping, extent rebuilds) together from real working-set size: enlarging a sharded cache without relaxing its O(N) write-lock stale-sweep cadence multiplies lock contention.
- Verify thread-local cache layout changes in `samples.txt`: batch per-draw TLS lookups into one `LocalKey::with` borrow, and keep hot small-way lookup tables inline rather than heap-backed `Vec` scans.
- Lend repeated draw windows individually from a content-keyed table into inline scratch and allocate `Arc` only on actual change. Load-check hot `Relaxed` atomic metadata (`checked_revision`, `referenced`) before storing so parallel workers keep read-hit cache lines shared.
- Account for physical vs logical retirement: logical eviction does not free GPU memory while a command buffer is still in flight.
- **Borrow large worker outputs in-place instead of staging moves:** box rare large optional payloads (`Option<Box<Marker>>`), keep worker slabs in-place (`PreparedChunk`), borrow `&PreparedDraw` directly on the serial recorder, and offload slab drops instead of copying multi-KB structs through intermediate `Vec`s.
- **Guard every COW `Arc::make_mut` and versioned `Table` write with exact equality first:** mutating an unchanged graphics/binding field both allocates/copies while parallel workers hold snapshots and spuriously bumps table versions (busting downstream caches). Compare float state bitwise (`f32::to_bits`) to preserve `-0.0` and NaN payloads.
- **Keep per-batch retention O(1) and pre-validate on workers:** replace linear `SmallVec::contains` on large per-batch pointer sets (buffers, gates) with a direct-mapped `[usize; 64]` filter or `FastHashSet`; bind pure-direct descriptor heaps straight from `pipeline.0.heap` without `OnceLock`/`Arc<Bound>` clone-drop per draw; run immutable draw checks (`validate_draw`) once on prep workers.
