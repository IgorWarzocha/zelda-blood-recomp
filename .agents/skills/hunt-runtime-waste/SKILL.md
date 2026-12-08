---
name: hunt-runtime-waste
description: "Use for runtime performance investigation, implementation, review and integration."
---

Attack the actual bottleneck holding displayed FPS down, not local micro-metrics. Prefer deleting layers and replacing bad data structures over adding caches around them.

## 1. Measure frame anatomy first
- Run `python3 tools/analyze_run.py <run_dir> --cpu --decode-unknown` (or `--compare <baseline> <candidate>`) to extract steady-state untraced FPS (`present.counter`), GPU `drm-engine-gfx` ms/f + GTT/VRAM from `window-*.json`, traced `frame-causal.tsv` spans (`nvn_preparation_owner_wait`, `nvn_direct_batch`, `nvn_cpu_gpu_wait`, `nvn_host_park`, `nvn_sdk` stalls), and per-role `cpu-profile-private/samples.txt` leaf + inclusive hotspots (with stripped `[unknown]` DSO offsets decoded via `objdump -t`).
- Use `nvn_direct_batch` events in `frame-causal.tsv` (zero overhead when `frame_trace` is off) to break down render-pass cuts (`end_rp_target`, `end_rp_store`, `end_rp_sampled_flush`, `end_rp_compare`, `end_rp_upload`, `end_rp_query_flush`) and track `nvn_preparation_owner_wait` for prep-worker lock contention. For VRAM/GTT spikes, run `--gpu-memory-audit` (`ZELDA_GPU_MEMORY_AUDIT=1`) to get 5s per-call-site VMA breakdowns in `game.err`.
- Attribute CPU by thread role (`nvn-prep-*`, `nvn-queue-progr`, `nvn-drop`, `guest-*`, `audren`, `host`). Summed worker CPU is not serial latency; **plot one steady frame's millisecond waterfall (`guest_present[N-1] → guest_present[N]`)** from `frame-causal.tsv` (`nvn_direct_batch` times, `present_handoff`, `nvnSyncWait`, `nvnEventGetValue`, `nvn_preparation_owner_wait`) before choosing a wave so you attack the true serial ceiling or head-of-line blocker instead of polishing parallel micro-metrics.
- When auditing broad cross-crate waste (accidentally disabled GPU hardware features vs self-inflicted CPU bookkeeping), parallel read-only explorer passes work well if you push back for exact `file:line` + Mesa RADV citations and cross-check every claim against live counters before acting (e.g., verify `UR` warp32 semantics and VGPR pressure before flipping PS wave size).

## 2. Decode stripped `[unknown]` and multiplier buckets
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
- Batch 3–4 orthogonal high-impact cuts per validation run.
- **Audit retiring code on in-place rewrites:** before and after replacing a subsystem, inspect `git show HEAD:<path>` for proven fast paths (parallel GPU compute cohorts, lock-free mapping snapshots, per-address fast paths, cross-batch state persistence) and diff `frame-causal.tsv` + `perf.data` against the pre-cut baseline to separate missing carried-over wins from newly introduced overhead before micro-tuning.
- Always verify activation end-to-end: check `readelf -d` / `LD_DEBUG=bindings` for linker interposition, check counters (`vk buffer pool` misses, `nvn_direct_batch`), and diff `perf.data` sample counts **and `libjemalloc` leaf callers in `samples.txt`** before/after — undersized `SmallVec` inline capacities trigger `try_grow` heap spills and heavier moves that can *increase* allocator overhead.
- Verify crisp `window-*.webp` output and zero lingering processes, then commit with measured numbers. If a change neither removes real work nor helps FPS, revert or redesign it.
