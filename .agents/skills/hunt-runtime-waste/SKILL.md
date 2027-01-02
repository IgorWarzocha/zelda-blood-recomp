---
name: hunt-runtime-waste
description: "Use for runtime performance investigation, implementation, review and integration."
---

Attack the actual bottleneck holding displayed FPS down, not local micro-metrics. Prefer deleting layers and replacing bad data structures over adding caches around them.

## 1. Measure frame anatomy first
- Start from `zelda verdict` (or the verdict at the end of `zelda bench`): compare clean-window FPS, GPU busy ms/f, GPU bubble ms/f, and CPU leaves to tell whether the GPU, one CPU thread, or serialisation between them is holding frame time. Use `zelda compare` for delta checks against the noise band and `zelda ab` for alternating guest library rounds that cancel clock drift, instead of hand-parsing `game.err`.
- Use opt-in `zelda bench --static --no-build --gpu-stats` (`ZELDA_GPU_STATS=1`) for render-pass cut reasons (`end_*` / `int_*`), barrier counts, submission counts, and mean GPU time per submission (`sub_ms` in `gpu_stats`), `--gpu-shaders` (`ZELDA_GPU_SHADER_STATS=1`) for per-shader GPU timestamp totals and top launches, and `--profile-cpu` for a 15s steady-state `perf record` (`cpu-profile-private/report.txt` + `perf.data`). Keep normal runs completely free of probe overhead.
- Before building a host workaround, check what the enabled hardware and installed Mesa RADV already do. Verify the loaded driver, the device feature and the live consumer. A faster camera angle or a special case for Forest does not qualify a runtime change.

## 2. Decode stripped `[unknown]` and multiplier buckets
- Count leaves from `zelda verdict` / `cpu-profile-private/report.txt` and `perf report` on `cpu-profile-private/perf.data`. Check stack coverage by role before comparing inclusive costs.
- Never skip `[unknown]` buckets in `libc.so.6`, `libdrm_amdgpu`, `libvulkan_radeon`, or `[vdso]`. Map raw offsets with `objdump -d` / `nm -D` and trace callers from `perf.data`.
- Hunt structural multipliers that show up across threads:
  - **Allocator churn / per-draw copies:** remove per-draw heap allocations, reuse scratch `Vec`s / `CallArena`s, borrow packed state structs instead of copying hundreds of bytes per draw, and watch for split-cache-line `vmovdqu` store-to-load forwarding stalls on Zen 3.
  - **Slow hashing / map churn on hot paths:** replace hash-map lookups on dense integer IDs or small working sets with direct-mapped flat tables, MRU caches, or collision-free open-addressed tables.
  - **Lock + linear scan contention:** keep slow OS/memory syscalls outside the core kernel mutex, use short TTAS spin before futex parking on brief critical sections, unlock before waking waiters, and keep inline command/object fast paths allocation-free.
  - **Per-object GPU buffer/ioctl churn:** suballocate dynamic uniforms and operands from persistently mapped resident slabs, batch transfers and sparse binds, and avoid synchronous CPU waits on new `vkQueueBindSparse` bindings or async compute timelines. RADV applies sparse binds before waiting on semaphores, so rebinding live ranges needs an idle GPU.
  - **Bridge / syscall multipliers:** throttle redundant `clock_gettime` probes on every guest leaf/checkpoint and replace x87 `fegetenv`/`fesetenv` with MXCSR-only `stmxcsr`/`ldmxcsr`.

## 3. Replace, batch, verify activation
- Collapse duplicate helpers, shadow maps and unnecessary abstraction layers when a flat table or atomic flag suffices.
- Batch compatible cuts to the same bottleneck. Keep a reversible boundary where two changes could mask each other's effect.
- Always verify activation end-to-end: check counters (`ZELDA_GPU_STATS=1`, `ZELDA_GPU_SHADER_STATS=1`), compare `perf.data` leaf deltas between `report.txt` files, and watch GPU clocks (`mclk` / `sclk`) so power-state shifts do not disguise real changes.
- Inspect `window-*.webp` screenshots and confirm zero lingering processes. Revert or redesign any change that fails to remove a measured bottleneck or regresses FPS. Record the matched result and any pacing tradeoff in the commit.
