---
name: hunt-runtime-waste
description: "Use for runtime performance investigation, implementation, review and integration."
---

Attack the actual bottleneck holding displayed FPS down, not local micro-metrics. Prefer deleting layers and replacing bad data structures over adding caches around them.

## 1. Measure frame anatomy first
- Start from `zelda verdict` (or the verdict at the end of `zelda bench`): its `Bound` line says whether the GPU or one CPU thread is saturated, or neither (serialisation between them). Use `zelda compare` for A/B deltas against the noise band, and `zelda frames` / `zelda sql` for the traced window, instead of hand-parsing `game.err`, `frame-causal.tsv` or `samples.txt`.
- Use `batches` for draw, dispatch and render-pass counts. Cut reasons and query counters live in `events.detail`: `zelda sql RUN "select detail from events where kind='nvn_direct_batch' limit 1"`. Check `end_rp_*` and `compare_batches` against actual GPU gaps. A pass ending is not a queue submission.
- For GPU gaps use `gpu` rows with `label='nvn_batch'`. Clip to the frame and take the union of busy intervals as `zelda frames` does. Nested host waits and parallel worker time also overlap. Use `spans` for `nvn_preparation_owner_wait` and `intervals` for `nvn_sdk`.
- Compare a steady frame with a slow one in `zelda frames RUN --all`. Use `frames.begin_ns` and `end_ns` to locate the last missing input before GPU work resumes. Separate `nvn-discovery`, `nvn-prep-*`, `nvn-queue-progr` and `nvn-drop` from guest and presentation threads. A busy worker off that path need not delay a present.
- Before building a host workaround, check what the enabled hardware and installed Mesa RADV already do. Verify the loaded driver, the device feature and the live consumer. A faster camera angle or a special case for Forest does not qualify a runtime change.

## 2. Decode stripped `[unknown]` and multiplier buckets
- Count leaves from the `samples` table in `zelda sql` (`ips.txt`). Some `samples.txt` records contain only a TID and timestamp. Join on both fields for callers. Check stack coverage by role before comparing inclusive costs. Dropping empty stacks can make host work look disproportionately expensive.
- Never skip `[unknown]` buckets in `libc.so.6`, `libdrm_amdgpu`, `libvulkan_radeon`, or `[vdso]`. Map raw offsets with `objdump -d` / `nm -D` and trace callers from `samples.txt`.
- Hunt structural multipliers that show up across threads:
  - **Allocator churn / arena locks:** prefer `libjemalloc.so.2` linked *ahead* of `libc.so.6` in `DT_NEEDED` and remove per-draw heap allocs (`thread_local!` scratch, `SmallVec`, flat arrays).
  - **Slow hashing / maps:** replace std `SipHash` (`RandomState` / `Sip13Rounds`) on internal keys with `platform::fast_hash::{FastHashMap, FastHashSet}`.
  - **Tree / range scans on hot paths:** replace `BTreeMap` / `RangeMap` overlays on small or page-indexed data with chunked arrays or flat sorted `Vec`s with O(1) min/max envelope checks.
  - **Lock + linear scan contention:** replace global `Mutex` + linear `VecDeque` scans on parallel worker paths with `RwLock` + `FastHashMap` (read lock on hit) or lock-free `OnceLock`.
  - **Per-object GPU buffer/ioctl churn:** suballocate tiny dynamic descriptor tables/arrays from a single resident Vulkan slab buffer instead of `vkCreateBuffer`/`vkAllocateMemory` per draw generation, and keep pooled buffers warm until headroom is actually tight.
  - **Bridge / syscall multipliers:** throttle redundant `clock_gettime` probes on every guest leaf/checkpoint and replace 60-cycle x87 `fegetenv`/`fesetenv` with MXCSR-only `stmxcsr`/`ldmxcsr`.

## 3. Replace, batch, verify activation
- Collapse duplicate helpers, shadow maps and recursive weak-observer graphs when a flat table or atomic flag suffices.
- Batch compatible cuts to the same bottleneck. Keep a reversible boundary where two changes could mask each other's effect.
- **Audit retiring code on in-place rewrites:** before and after replacing a subsystem, inspect `git show HEAD:<path>` for proven fast paths (parallel GPU compute cohorts, lock-free mapping snapshots, per-address fast paths, cross-batch state persistence) and run `zelda compare` (CPU role and leaf movers) against the pre-cut baseline to separate missing carried-over wins from newly introduced overhead before micro-tuning.
- Always verify activation end-to-end: check `readelf -d` / `LD_DEBUG=bindings` for linker interposition, check counters (`vk buffer pool` misses, `nvn_direct_batch`), and diff `perf.data` sample counts **and `libjemalloc` leaf callers in `samples.txt`** before/after — undersized `SmallVec` inline capacities trigger `try_grow` heap spills and heavier moves that can *increase* allocator overhead.
- Read the `zelda look` sheet and confirm zero lingering processes. Revert or redesign a change that fails to remove a measured bottleneck or regresses FPS. Record the matched result and any pacing tradeoff in the commit.
