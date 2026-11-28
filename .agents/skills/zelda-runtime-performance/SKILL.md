---
name: zelda-runtime-performance
description: "Read before investigating Zelda runtime performance or integrating performance PRs."
---

Goal: recognisable, playable **60 FPS Kokiri Forest** (and 60 FPS intro movies) on Igor's desktop (`Ryzen 7 5800X3D`, `RX 9070 XT` RDNA 4, `Mesa RADV`).

## Standard Forest validation command (Herdr only)
Launch builds and runs via Herdr (`hc run --bg` + `hc wait --timeout 300`), never shell waits or polling. Check `pgrep -af "target/release/host|gamescope"` is clean after any interrupted run. Avoid unnecessary edits to `ampere-spirv` so the warm shader disk cache stays hot.

```bash
ADDR=$(hc run --bg -- env radv_cooperative_matrix2_nv=true python3 tools/profile_causal.py --perf-unprivileged --perf-decoder /home/igorw/.local/bin/perf-zelda-unwind --perf-unwind-style libunwind --after-load 60 --sample-seconds 10 --launch python3 tools/run-game.py performance --build --private-display --seconds 125 --frame-causal-manual | python3 -c "import sys,json; print(json.load(sys.stdin)['address'])") && echo "Launched $ADDR" && hc wait --timeout 300 "$ADDR"
```

Use the qualified default native guest. For an A/B, select the exact candidate with `--native-code` and its receipt with `--native-product`. Let the normal three automated A presses load Forest. Do not add movement, camera or Talk inputs to the matched run.

Always check after each run:
1. Untraced steady-state FPS (`game.err` `present.counter` deltas for `t >= 105s`, 10s buckets).
2. Traced FPS + spans (`report-exit-frame_causal.txt` + `frame-causal.tsv` span totals).
3. Latest steady-state screenshot (`window-*.webp` via `read_file`) to confirm crisp rendering. When diagnosing visual/motion artifacts after Forest load, pass `--record-video 12 --record-video-delay 5` to `tools/run-game.py` and inspect `gameplay.mp4` directly via `read_file`.
4. `cpu-profile-private/samples.txt` per-role leaf and inclusive breakdown.

## Current live critical path (update as walls fall)
Baseline at commit `77351e5db` (~5.51 FPS untraced / ~4.75 FPS traced, frame ~181 ms untraced):
1. **`nvn-prepare` (21.1% total CPU, ~143 ms/f serial on 1 core while 12 `nvn-record-*` workers are ~90% idle):**
   - `StageSite::capture_geometry` (27.1%), `Captured::capture` (15.6%), `State::capture_template` (14.9%), `Selections::select` (13.3%), `CapturedBanks::capture` (11.5%).
   - Root structural driver: `ExecutionPlan` compiles ~90 times per 6 frames, resetting `DrawTemplate` / `StageSite` cold on every rebuilt list; parallelization uses tiny per-draw jobs (~2,730/f) instead of coarse parallel draw batches.
2. **`nvn-queue-progr` (21.2% total CPU, ~139 ms/f active + ~70 ms/f `nvn_host_park`):**
   - `AliasPrefix::append` / `Aliases::commit` / `Planes` / `RangeMap` / `Cut::depth_repair`.
   - `capture_planned_input` / `capture_gap` / `Sources::visit`.
   - `vk buffer pool` misses (`84,102` misses in 118,784 requests, `idle_bytes=0`) and `Bound::drop_slow` (`libdrm_amdgpu` / `libvulkan_radeon`).
3. **`guest` (23.3% total CPU across guest threads):**
   - `compiled-guest/bridge`: `__vdso_clock_gettime` in `cg_native_leaf_admit` / `checkpoint`, plus `fesetenv` / `fegetenv` x87 overhead.
   - `Mutex::lock_contended` (`BufferObjects` / `Shared::remove_from` + `sampler_with_options`), and `memory::host` `PageStates` / `GuardedPages` `BTreeMap` lookups.
4. **`nvn_native_page_admit` (~41 ms/f, single read faults 22–50 ms)** and **`nvn_host_park` (`word=false` ~52 ms/f)** stalling queue/guest overlap.
5. **`nvn-record-*` workers (25.8% total CPU spread across 12 threads):** `StageSite::packet` (56.7%), `Binding::bind` (16.5%), `sampler_with_options` mutex contention.

Keep existing correctness contracts intact: real guest faults, exact byte visibility, original failure precedence, and physical retirement before storage reuse.
