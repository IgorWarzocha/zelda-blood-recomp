---
name: retain-runtime-proofs
description: "Use when hot paths repeat validation, scan unchanged metadata, copy immutable data or move unexpectedly large values."
---

Trust inputs their owner guarantees are immutable (including dumped game images and sealed shader metadata) — never rehash or revalidate them downstream.

## Keep proofs cheap and flat
- Prefer **flat sorted vectors, chunked arrays, or a single `AtomicBool`/`u64` generation** over `BTreeMap`s, recursive `SharedOwner` graphs, `Weak` closure slabs, or dual shadow indexes.
- Invalidate at the actual mutation boundary using exact owner identity + byte range; remember same-value/ABA writes can still invalidate, whereas read-only replica acquires do not.
- Separate immutable structure (shader source, binding layout, input plan) from mutable execution operands and completion lifetimes. Retain immutable products directly on their owning object (`OnceLock` / direct slot) rather than rebuilding keys in a downstream cache.
- Size caches and amortization intervals (`trim`, weak-pointer sweeping, extent rebuilds) from real working-set size so cleanup never scans the table on hot ticks.
- Account for physical vs logical retirement: logical eviction does not free GPU memory while a command buffer is still in flight.
