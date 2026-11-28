---
name: zelda-runtime-performance
description: "Read before investigating Zelda runtime performance or integrating performance PRs."
---

Goal: recognisable, playable **60 FPS Kokiri Forest** (and 60 FPS intro movies) on Igor's desktop (`Ryzen 7 5800X3D`, `RX 9070 XT` RDNA 4, `Mesa RADV`).

## Standard Forest validation command (Herdr only)
Launch builds and runs via Herdr (`hc run --bg` + `hc wait --timeout 300`), never shell waits or polling. Check `pgrep -af "target/release/host|gamescope"` is clean after any interrupted run. Avoid unnecessary edits to `ampere-spirv` so the warm shader disk cache stays hot.

`tools/run-game.py` now defaults to `radv_cooperative_matrix2_nv=true` and uncapped gameplay CPU (`--cpu-limit 100`), and `tools/profile_causal.py` defaults to unprivileged sampling with auto-detected `~/.local/bin/perf-zelda-unwind` (`libunwind`). Standard Forest launch:

```bash
ADDR=$(hc run --bg -- python3 tools/profile_causal.py --forest | python3 -c "import sys,json; print(json.load(sys.stdin)['address'])") && echo "Launched $ADDR" && hc wait --timeout 300 "$ADDR"
```

Pass extra runner flags after `--` (e.g. `python3 tools/profile_causal.py --forest -- --record-video 12 --record-video-delay 5` or `-- --native-code <path> --native-product <receipt>`). Use the qualified default native guest unless A/B testing a candidate. Let the normal three automated A presses load Forest. Do not add movement, camera or Talk inputs to the matched run.

Always check after each run:
1. Untraced steady-state FPS (`game.err` `present.counter` deltas for `t >= 105s`, 10s buckets).
2. Traced FPS + spans (`report-exit-frame_causal.txt` + `frame-causal.tsv` span totals).
3. Latest steady-state screenshot (`window-*.webp` via `read_file`) to confirm crisp rendering. When diagnosing visual/motion artifacts after Forest load, pass `-- --record-video 12 --record-video-delay 5` and inspect `gameplay.mp4` directly via `read_file`.
4. `cpu-profile-private/samples.txt` per-role leaf and inclusive breakdown.

## Current live critical path (update as walls fall)
Batch 5 baseline (~6.25 FPS untraced / ~5.25 FPS traced, frame ~160 ms untraced):
1. **`nvn-prepare` (~139 ms/f serial on 1 core while 12 `nvn-record-*` workers remain mostly idle):**
   - `StageSite::capture_geometry`, `Captured::capture`, `State::capture_template`, `Selections::select`, `CapturedBanks::capture`.
   - Root structural driver: `ExecutionPlan` compiles frequently per frame, resetting `DrawTemplate` / `StageSite` cold on rebuilt lists; parallelization uses tiny per-draw jobs instead of coarse parallel draw batches.
2. **`nvn-queue-progr` (~128 ms/f active + `nvn_host_park`):**
   - `AliasPrefix::append` / `Aliases::commit` / `Planes` / `Cut::depth_repair`.
   - `capture_planned_input` / `capture_gap` / `Sources::visit`.
   - Vulkan descriptor/sync & driver submission overhead (`libvulkan_radeon` / `libdrm_amdgpu`) and `Bound::drop_slow`.
3. **`nvn_native_page_admit` & `nvn_host_park`:** stalling queue/guest overlap (`word=false` waiting on guest vs `word=true` waiting on queue/fault progress).
4. **`guest` & host/guest dispatch/lock wakeups:** remaining `Mutex::lock_contended` (`BufferObjects` / `Shared::remove_from`), remaining `clock_gettime` probes, and NVN callback dispatch overhead.
5. **`nvn-record-*` workers (spread across 12 threads):** `StageSite::packet`, `Binding::bind`.

Keep existing correctness contracts intact: real guest faults, exact byte visibility, original failure precedence, and physical retirement before storage reuse.
