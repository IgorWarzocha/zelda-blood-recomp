---
name: zelda-runtime-performance
description: "Read before investigating Zelda runtime performance or integrating performance PRs."
---

Goal: recognisable, playable **60 FPS Kokiri Forest** (and 60 FPS intro movies) on Igor's desktop (`Ryzen 7 5800X3D`, `RX 9070 XT` RDNA 4, `Mesa RADV`).

## Standard Forest validation command (Herdr only)
Launch builds and runs via Herdr (`hc run --bg`, `hc wait`, `hc read`, `hc get`, `hc ls`), never shell waits or polling. Check `pgrep -af "target/release/host|gamescope"` is clean after any interrupted run. Batch `ampere-spirv` edits into dedicated compiler waves (bumping `ABI_VERSION` on ABI changes) so local shader/pipeline prep runs once per wave.

`tools/run-game.py` now defaults to `radv_cooperative_matrix2_nv=true` and uncapped gameplay CPU (`--cpu-limit 100`), and `tools/profile_causal.py` defaults to unprivileged sampling with auto-detected `~/.local/bin/perf-zelda-unwind` (`libunwind`). Standard Forest launch:

```bash
ADDR=$(hc run --bg -- python3 tools/profile_causal.py --forest | python3 -c "import sys,json; print(json.load(sys.stdin)['address'])") && echo "Launched $ADDR" && hc wait --timeout 300 "$ADDR"
```

Pass extra runner flags via `--launch` / `--` (e.g. `--gpu-memory-audit` for 5s VMA site snapshots in `game.err`, or `--record-video 12 --record-video-delay 5`). Use the qualified default native guest unless A/B testing a candidate. Keep `MAILBOX` as default present mode (never revert to `FIFO`). Watch for physical gamepad stick drift on headless runs when comparing static vs walking VRAM/FPS.

Always check after each run:
1. Untraced steady-state FPS (`game.err` `present.counter` deltas for `t >= 105s`, 10s buckets).
2. Traced FPS + spans (`report-exit-frame_causal.txt` + `frame-causal.tsv` span totals).
3. Latest steady-state screenshot (`window-*.webp` via `read_file`) to confirm crisp rendering. When diagnosing visual/motion artifacts after Forest load, pass `-- --record-video 12 --record-video-delay 5` and inspect `gameplay.mp4` directly via `read_file`.
4. `cpu-profile-private/samples.txt` per-role leaf and inclusive breakdown.

## Current live critical path (update as walls fall)
Post-Wave-6C baseline (~22.3 FPS untraced / ~23.3 FPS peak bucket, `6.63 GiB` VRAM, CPU parking `~22.4 ms/f`):
1. **GPU wall (`drm-engine-gfx ~31.4 ms/f`, `GPU batch busy ~33.9 ms/f` → target `<16.6 ms/f`):**
   - **12-shader indirect compute batch (`~11.1 ms/f`, `1.93 MB` RADV ISA, up to `345 KB` per shader):** inspect SPIR-V bloat (`native-products.sqlite`) and RADV binary sizes (`vulkan-pipelines/*.artifacts.sqlite3`) and isolate top dispatches.
   - **GPU inter-batch bubbles (`~16.1 ms/f`) and render-pass cuts (`~177/f`):** `cmd_bar ~70/f` and mid-pass `cmd_buf ~32.5/f` (`nvnCommandBufferUpdateUniformBuffer` `Op::Copy`).
2. **VRAM / GTT residency (`~6.6 GiB` VRAM / `~6.0 GiB` GTT):** use `--gpu-memory-audit` (`ZELDA_GPU_MEMORY_AUDIT=1`) immediately if VRAM climbs during movement/camera pans instead of guessing.
3. **Visual regression guard:** verify crisp Switch 2-faithful Kokiri Forest lighting, solid static geometry, zero 64×64 swapchain checkerboard tiles, and zero white grass before accepting batches. Verify unusual fog/haze (like Kokiri Forest's authored drifting ground mist) against Switch 2 reference footage before blaming texture transcoding.

Keep existing correctness contracts intact: real guest faults, exact byte visibility, original failure precedence, and physical retirement before storage reuse.
