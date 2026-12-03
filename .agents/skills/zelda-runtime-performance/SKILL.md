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
Post-visual-fix baseline (~29–33 FPS steady state in Kokiri Forest, ~30–34 ms/f):
1. **Wave 5 CPU wall (~30–34 ms/f → target <16.6 ms/f for playable 60 FPS):**
   - Profile the fresh steady-state `perf.data` + `frame-causal.tsv` with `python3 tools/analyze_run.py <run_dir> --cpu --decode-unknown` before choosing cuts.
   - Focus on serial `nvn-prepare` / `nvn-queue-progr` critical-path spans, `nvn_host_park` / `nvn_native_page_admit` overlap stalls, Vulkan submission/descriptor churn (`libvulkan_radeon` / `libdrm_amdgpu`), and remaining guest/bridge dispatch overhead.
2. **VRAM / GTT residency:** monitor `VRAM` in HUD / `window-*.json` (~10–12 GiB on 16 GiB RX 9070 XT) and avoid spilling into GTT.
3. **Visual regression guard:** verify crisp Switch 2-faithful Kokiri Forest lighting, solid static geometry, and zero white grass across camera pans (`--pan-360` or recorded route) before accepting performance batches.

Keep existing correctness contracts intact: real guest faults, exact byte visibility, original failure precedence, and physical retirement before storage reuse.
