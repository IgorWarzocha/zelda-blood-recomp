---
name: zelda-runtime-performance
description: "Read before investigating Zelda runtime performance or integrating performance PRs."
---

Goal: recognisable, playable **60 FPS Kokiri Forest** (and 60 FPS intro movies) on Igor's desktop (`Ryzen 7 5800X3D`, `RX 9070 XT` RDNA 4, `Mesa RADV`).

## Standard Forest validation command (Herdr only)
Launch builds and runs via Herdr (`hc run --bg`, `hc wait`, `hc read`, `hc get`, `hc ls`), never shell waits or polling. Check `pgrep -af "target/release/host|gamescope"` is clean after any interrupted run. Batch `ampere-spirv` edits into dedicated compiler waves (bumping `ABI_VERSION` on ABI changes) so local shader/pipeline prep runs once per wave. Always format and commit `ampere-spirv` **before** running offline shader/pipeline prep (`ZELDA_DIRECT_COMPILER_ID` hashes `ampere-spirv` source bytes, so formatting afterward changes the ID); read the active ID from `build/profile-rust/shader-cache/native-preparation-target.tsv`.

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
Post-Wave-10 baseline (`94977ea59`: ~24.9 FPS peak / ~19.9 FPS traced, `~5.5 GiB` VRAM, `stage_compiles=0`):
1. **GPU wall (`GPU batch busy ~28.3–30.0 ms/f` → target `<16.6 ms/f`):**
   - **12-shader indirect compute batch (`~7.5 ms` down from `10.4–14.9 ms` after 1-level sparse flat PT + unified fault epilogue + HW RNE `I2F`):** remaining cost is per-`LDG`/`STG` PTE load + `s_and_saveexec_b32` fault diamond → **Host-Qualified SSBO Direct BDA** (`c[0]` contiguous spans via `PageTable::translate_host_contiguous`).
   - **Remaining RP/barrier cuts:** `0x10`/`0x20` barriers still carry `ALL_SHADERS`, blocking `VK_KHR_dynamic_rendering_local_read` in-RP `BY_REGION` merges (`cmd_bar ~67/f`).
2. **GPU idle / CPU serialization wall (`~18.4 ms/f` = 38% GPU idle):**
   - Serial `nvn_issue ~31 ms/f` on `nvn-queue-progr` (`AliasPrefix::append_plan`, `CachedPacket::materialize`, `Selections::select`, per-draw `PhysicalInputs` allocs) and parallel `nvn-record-*` (`~141 ms/f` across 8 workers).
   - Re-link `oot-rust-native.so` with a fresh `--layout-profile` hot-RX ordering pass after guest `lifter`/`bridge` changes.
3. **VRAM / GTT residency (`~5.5 GiB` VRAM):** use `--gpu-memory-audit` (`ZELDA_GPU_MEMORY_AUDIT=1`) immediately if VRAM climbs during movement/camera pans instead of guessing.
3. **Visual regression guard:** verify crisp Switch 2-faithful Kokiri Forest lighting, solid static geometry, zero 64×64 swapchain checkerboard tiles, and zero white grass before accepting batches. Verify unusual fog/haze (like Kokiri Forest's authored drifting ground mist) against Switch 2 reference footage before blaming texture transcoding.

Keep existing correctness contracts intact: real guest faults, exact byte visibility, original failure precedence, and physical retirement before storage reuse.
