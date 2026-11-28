# Kokiri Forest Performance Overhaul (Batches 1–4)

- **Date:** 2026-11-28
- **Target:** Kokiri Forest steady-state FPS (`present.counter` untraced FPS and `frame-causal.tsv` traced spans) on Igor's desktop (`gfx1201` / AMD RDNA 4, Mesa/RADV)
- **Baseline:** `4.82 FPS` untraced (`3.878 FPS` traced) at [`build/diagnostics/20261128T190612.181656Z-performance`](file:///home/igorw/Documents/zelda-rust/build/diagnostics/20261128T190612.181656Z-performance)
- **Latest Verified:** `5.989 FPS` untraced (`5.143 FPS` traced) at [`build/diagnostics/20261128T201015.980702Z-performance`](file:///home/igorw/Documents/zelda-rust/build/diagnostics/20261128T201015.980702Z-performance) (`+24.3%` over `4.82 FPS` baseline, `+23.4%` over `4.852 FPS` Batch 1 baseline; `+32.6%` traced FPS)

---

## Scoreboard Across Batches

| Stage | Commit | Untraced Steady FPS | Traced FPS | Traced Key Span Deltas |
|---|---|---:|---:|---|
| Baseline | pre-Batch 1 | `4.82` (`4.852` re-baselined) | `3.878` | `nvn_submit_realize 184.96 ms/f`, `nvn_queue_owner 162.43 ms/f`, `nvn_issue_aliases 36.40 ms/f` |
| Batch 1 | [`4f48555d5`](file:///home/igorw/Documents/zelda-rust/host/src/graphics/guest_memory/residency/intervals.rs) | `4.852` | `4.116` (`+6.1%`) | `nvn_submit_realize 184.96 -> 167.97 ms/f`, `nvn_queue_owner 162.43 -> 158.44 ms/f`, `nvn_issue_aliases 36.40 -> 34.00 ms/f` |
| Policy | `7100b179e` | — | — | Relaxed hard 500-line file cap in `AGENTS.md` to cohesion/readability guidance |
| Batch 2 | `6305529a2` | `5.483` (`+13.0%`) | `4.474` (`+8.7%`) | `nvn_queue_owner 175.67 -> 144.66 ms/f`, `nvn_issue_aliases 36.90 -> 28.75 ms/f` |
| Batch 3 | `77351e5db` | `5.513` (`+0.5%`) | `4.751` (`+6.2%`) | `nvn_submit_realize 162.76 -> 143.44 ms/f`; `Sip13Rounds`/`RandomState 125 -> 53`; `depth_repair`/`islands 68 -> 45` |
| Docs/Skills | `db71e4d23` | — | — | Overhauled `AGENTS.md` and `.agents/skills/*/SKILL.md` (759 -> 97 lines of forensic playbook) |
| Batch 4 | `5fbe7ab45` | `5.989` (`+8.6%`) | `5.143` (`+8.3%`) | `PageStates 58 -> 3`, `GuardedPages 28 -> 4`, `clock_gettime 85 -> 28`, `fegetenv`/`fesetenv 23 -> 0`, `sampler_with_options 41 -> 15`, `lock_contended 89 -> 69`, `nvn_host_park 69.83 -> 56.20 ms/f` |

Batch 4 untraced 10-second steady buckets: `[5.82, 5.89, 5.94, 6.17, 6.12, 5.92, 6.09]`. Visually verified crisp in `window-183.webp` (`VRAM 15.5/15.9 GiB`, `unretained=0`).

---

## Batch 1 (`4f48555d5`): Residency Intervals, Alias Pruning, Native Plan Lifetime & Heap Caching

- **Two-tier `Intervals<T>` ([`intervals.rs`](file:///home/igorw/Documents/zelda-rust/host/src/graphics/guest_memory/residency/intervals.rs), [`flat.rs`](file:///home/igorw/Documents/zelda-rust/host/src/graphics/guest_memory/residency/intervals/flat.rs), [`iter.rs`](file:///home/igorw/Documents/zelda-rust/host/src/graphics/guest_memory/residency/intervals/iter.rs)):** Replaced `BTreeMap` pointer-chasing on small/medium residency sets with an L1-hot sorted flat tier (`FLAT_LIMIT = 64` initially, later raised to `512`) plus zero-allocation enum iterators.
- **Dirty extent tracking & alias group pruning (`Planes::maybe_refresh_image_extents()`, `aliases/replicas/groups.rs`, `coherency/sources.rs`):** Avoided full 512-period `Vec<Weak<AtomicU64>>::retain` sweeps across alias replica groups and switched coherency sources to `FastHash`.
- **Removed per-draw weak-closure `Lease` overhead on native entries ([`lifetime.rs`](file:///home/igorw/Documents/zelda-rust/nvn/src/execute/plan/lifetime.rs), `retention.rs`, `retention/admission.rs`):** Replaced `LaunchPlan` weak-closure lease registration on native entries (`!retains_backing`) with lightweight `Arc<AtomicBool>` flags.
- **Gutted recursive `SharedOwner` / `children()` / `Use` graph (`materials/retention.rs`, `budget.rs`, `materials.rs`):** Flattened over-engineered retention ownership tracking.
- **Cached buffer `HeapDescriptor`s ([`heap.rs`](file:///home/igorw/Documents/zelda-rust/nvn/src/descriptor/heap.rs)):** Cached `HeapDescriptor` entries on `HeapPlans`, added an early return in `GraphicsHeapArray::commit`, and marked `ResidentHeap::cell` `#[inline]`.

---

## Batch 2 (`6305529a2`): `jemalloc` Allocator Swap, Worker Offload, `FastHash`, Duplicate Map Deletion

- **Global allocator swap to `jemalloc` ([`host/src/main.rs`](file:///home/igorw/Documents/zelda-rust/host/src/main.rs)):**
  - Linked `libjemalloc.so.2` via `#[link(name = "jemalloc")] extern "C" { fn mallctl(...); }` in `host/src/main.rs`.
  - **Key gotcha caught & fixed:** Simply placing `-ljemalloc` in Rust link args put `libjemalloc.so.2` *after* `libc.so.6` in `DT_NEEDED`, causing `malloc`/`free` to still resolve to glibc. Anchoring `mallctl` in the binary forced `libjemalloc.so.2` ahead of `libc.so.6` in `DT_NEEDED` (verified via `readelf -d` and `LD_DEBUG=bindings`).
- **Deleted duplicate `images` map & expanded flat intervals (`aliases/planes.rs`, `intervals/flat.rs`):** Removed redundant alias plane map maintenance, raised `FLAT_LIMIT` from `64` to `512`, and added single-pass `flat::set_disjoint` / `covers_disjoint`.
- **Moved `Plan::build` off queue owner thread onto `nvn-record-*` workers ([`program.rs`](file:///home/igorw/Documents/zelda-rust/nvn/src/program.rs), `build.rs`, `preparation.rs`, `plan/projection.rs`, `inputs/projection.rs`, `native_backend/preparation.rs`, `list/native.rs`):** Published `client_plan: OnceLock` on `nvn::Program` during parallel recording rather than blocking single-threaded queue submission.
- **Repository-wide `FastHash` helper ([`fast_hash.rs`](file:///home/igorw/Documents/zelda-rust/platform/src/fast_hash.rs)):** Eliminated hot SipHash maps across `nvn/src/program/{images,ordered}.rs`, `nvn/src/descriptor/layout/graphics.rs`, `host/src/graphics/guest_shaders/prediction.rs`, `host/src/graphics/guest_commands/render/pipelines.rs`, `pipelines/startup/dispatch.rs`, and `kernel/src/thread.rs`. Also removed dead charge helpers in `descriptors/rows/{charge,samplers}.rs` and `resident/material/charge.rs`.

---

## Batch 3 (`77351e5db`): `ArraySlab` GPU Suballocator, Remaining `FastHash`, `tiling` Fast Paths

- **`ArraySlab` power-of-two GPU slab suballocator ([`resident.rs`](file:///home/igorw/Documents/zelda-rust/vk/src/gpu/game/graphics/retained_heap/resident.rs), `array.rs`):** Replaced storming per-array descriptor buffer allocations with pooled slab suballocations.
- **Swept remaining SipHash hot paths:** Swapped 8 remaining hot hashers (`nvn/src/footprint.rs`, `list/plan/compile.rs`, `list.rs`, `material/effects.rs`, `program/outputs/cut.rs`, `execute/images.rs`, `image_footprint.rs`, `material/sampled.rs`) and removed a duplicate local `FastHash` in `coherency/sources.rs`.
- **Tightened tiling repair & islands ([`repair.rs`](file:///home/igorw/Documents/zelda-rust/nvn/src/tiling/repair.rs), [`islands.rs`](file:///home/igorw/Documents/zelda-rust/nvn/src/tiling/islands.rs), `aliases/copies.rs`):** Added `full` fast path and linear `contains` in `tiling::repair`, `req_cursor` monotonic scan in `aliases/copies.rs`, and `thread_local! GRID` reuse in `tiling::islands`.

---

## Process & Documentation Reset (`7100b179e`, `db71e4d23`)

- Relaxed the rigid 500-line per-file limit in [`AGENTS.md`](file:///home/igorw/Documents/zelda-rust/AGENTS.md) so modules optimize for cohesion and clear ownership instead of artificial splitting and helper duplication.
- Rewrote [`AGENTS.md`](file:///home/igorw/Documents/zelda-rust/AGENTS.md) and all six skill files under `.agents/skills/` (cutting 759 lines of stale narrative down to 97 lines of actionable forensic rules: `perf.data` with libunwind/DWARF + leaf/inclusive stacks across *all* threads including stripped `[unknown]` buckets in `libc`, `libjemalloc`, `libdrm`, `libvulkan_radeon`, and vDSO; checking untraced `present.counter` alongside traced `frame-causal.tsv`; verifying activation end-to-end; and checking VRAM headroom).

---

## Batch 4 (`5fbe7ab45`): Lockless Sampler Cache, O(1) PageStates, Sorted GuardedPages, MXCSR-Only Guest FPU & VRAM Balance

- **Sampler cache contention (`nvn/src/descriptor/sampler.rs`, `nvn/src/preparation.rs`):** Replaced `Mutex<VecDeque>` on `nvn::descriptor::sampler::Cache` with `RwLock<FastHashMap>` + an `AtomicBool` fast emptiness flag, dropping `sampler_with_options` samples `41 -> 15` and `lock_contended` `89 -> 69`.
- **O(1) host `PageStates` ([`page_states.rs`](file:///home/igorw/Documents/zelda-rust/memory/src/host/page_states.rs)):** Replaced `BTreeMap` lookup/mutation with a 2-level chunked page array (`CHUNK_PAGES = 4096`), dropping `PageStates` samples `58 -> 3`.
- **Flat `GuardedPages` ([`pages.rs`](file:///home/igorw/Documents/zelda-rust/memory/src/host/guard/pages.rs)):** Replaced tree tracking with a sorted flat `Vec` (`FLAT_LIMIT = 512`) and quick `min`/`max` envelope reject, dropping `GuardedPages` samples `28 -> 4`.
- **Compiled-guest FPU & checkpoint syscall cut (`compiled-guest/bridge/src/fp.rs`, `checkpoint.rs`):**
  - Replaced heavy x87+SSE `fegetenv`/`fesetenv` calls on native guest transitions with MXCSR-only `stmxcsr`/`ldmxcsr` (`fesetenv`/`fegetenv` samples `23 -> 0`) and throttled `clock_gettime` in `checkpoint.rs` (`85 -> 28` samples).
  - Rebuilt [`oot-rust-native-fast-bridge.so`](file:///home/igorw/Documents/zelda-rust/build/compiled-guest/resolved-recorder-bf1e9ed1b/oot-rust-native-fast-bridge.so) (`NONE_FEENV_CLEAN`).
- **Caught & reverted a VRAM cliff in `buffer_pool.rs`:**
  - Retaining extra idle buffers pushed VRAM usage to `16.2 / 15.9 GiB`, starving `tape_cache` (`unretained = 307`) and hurting FPS.
  - Reverted `buffer_pool.rs` and sized `ArraySlab` to `ARRAY_SLAB_BYTES = 8 MiB`, restoring VRAM to `15.5 / 15.9 GiB` (`unretained = 0`).

---

## Remaining Top Bottlenecks Going Forward (at ~6.0 FPS)

1. **`nvn-queue-owner` (~145–160 ms/frame, serialized):** Queue command submission, alias issuance (`nvn_issue_aliases`), and host realization (`nvn_submit_realize`) still gate frame progression and leave host/GPU starved (`nvn_host_park ~56 ms/f`).
2. **Vulkan descriptor/sync & driver submission overhead:** `libvulkan_radeon` and `libdrm` submission/fence/descriptor churn inside queue realization and memory coherency checks.
3. **Host/guest synchronization & remaining `clock_gettime` / lock wakeups:** Contended locks (`lock_contended 69` samples) and wakeup latency between `guest-cpu`, `nvn-record-*`, `nvn-queue-owner`, and Vulkan submission.
