---
name: zelda-runtime-performance
description: "Read before investigating Zelda runtime performance or integrating performance PRs."
---

Goal: recognisable, playable **60 FPS Kokiri Forest** (and 60 FPS intro movies) on Igor's desktop (`Ryzen 7 5800X3D` 8C/16T, `RX 9070 XT` RDNA 4, `Mesa RADV`).

## Standard Forest validation command (Herdr only)
Launch builds and runs via Herdr (`hc run --bg`, `hc wait`, `hc read`, `hc get`, `hc ls`), never shell waits or polling. Check `pgrep -af "target/release/host|gamescope"` is clean after any interrupted run. Batch `ampere-spirv` edits into dedicated compiler waves (bumping `ABI_VERSION` on ABI changes) so local shader/pipeline prep runs once per wave. Always format and commit `ampere-spirv` **before** running offline shader/pipeline prep (`ZELDA_DIRECT_COMPILER_ID` hashes `ampere-spirv` source bytes, so formatting afterward changes the ID); read the active ID from `build/profile-rust/shader-cache/native-preparation-target.tsv`.

`tools/run-game.py` now defaults to `radv_cooperative_matrix2_nv=true` and uncapped gameplay CPU (`--cpu-limit 100`), and `tools/profile_causal.py` defaults to unprivileged sampling with auto-detected `~/.local/bin/perf-zelda-unwind` (`libunwind`). Standard Forest launch:

```bash
ADDR=$(hc run --bg -- python3 tools/profile_causal.py --forest | python3 -c "import sys,json; print(json.load(sys.stdin)['address'])") && echo "Launched $ADDR" && hc wait --timeout 300 "$ADDR"
```

Pass extra runner flags via `--launch` / `--` (e.g. `--gpu-memory-audit` for 5s VMA site snapshots in `game.err`, or `--record-video 12 --record-video-delay 5`). Use the qualified default native guest unless A/B testing a candidate. Keep `MAILBOX` as default present mode (never revert to `FIFO`). Watch for physical gamepad stick drift on headless runs when comparing static vs walking VRAM/FPS.

Always check after each run:
1. Untraced steady-state FPS (`game.err` `present.counter` deltas for `t >= 105s`, 10s buckets) — watch whether `perf record` overlaps the middle 30s of the 60s window and dips those buckets.
2. Traced FPS + spans (`report-exit-frame_causal.txt` + `frame-causal.tsv` span totals) and **matched camera angle / draw count** (`rp_cont` + minimap heading in `window-*.webp`): `profile_causal.py --forest` can finish the 360° pan facing the Kokiri House (`~1,440` draws, `+3 FPS` easier) vs the open Forest valley (`~2,490` draws); never compare unmatched angles.
3. Latest steady-state screenshot (`window-*.webp` via `read_file`) to confirm crisp rendering. When diagnosing visual/motion artifacts after Forest load, pass `-- --record-video 12 --record-video-delay 5` and inspect `gameplay.mp4` directly via `read_file`.
4. `cpu-profile-private/samples.txt` per-role leaf and inclusive breakdown.
5. For any `ampere-spirv` wave, run `spirv-val --target-env vulkan1.3 --scalar-block-layout` on compiled `TKNSPV03` blobs in `native-products.sqlite` and verify the target execution mode / opcode (`EarlyFragmentTests`, zero `OpAtomicIAdd`/`OpKill`) actually activated in live shaders before assuming the optimization fired.

## Current live critical path (update as walls fall)
Post-Wave-15 baseline (`7c8c37e34`, matched Kokiri House view `rp_cont=1460.4`: `29.11` last-10s / `29.64` peak / `23.54` traced FPS, `16.06` 360° pan, `7.4 GiB` VRAM, `14.42 GiB` RAM, `stage_compiles=0`, `0` GPU faults):
1. **Steady-state ~30 FPS ceiling & `nvn_host_park` (`22.3 ms/f`, `GPU queue: Up to 1 pending`):**
   - Serial `nvn_queue_owner` (`19.3 ms/f`) and `nvn_submit_realize` (`20.5 ms/f`) are halved; audit GPU busy time vs guest/present double-buffer pacing as the primary wall.
2. **Second-pass `nvn_ordered_encoding` fallbacks (`73.5/f`, `reused=0`) & `nvn_parallel_preparation_job` (`118.6 ms/f`):**
   - Expand `Preparation::finish_chunk_inline` pre-encode hit rate (currently gated by `ops.len() >= 32`, `late_launches`, `bridges`, `report_demands`) to cut second-pass encoding and `nvn_submit_worker_batch` (`7.8 ms/f`).
3. **Remaining `nvn_issue_aliases` (`7.37 ms/f`) & 360° pan (`16.06 FPS`, mid-pan `10.67 FPS`):**
   - Target unseen-angle pan bursts (`fast_links=655`, alias/encoding spikes) and remaining serial alias walks.
4. **GPU wall (`~22–25 ms/f` depending on angle → target `<16.6 ms/f`):**
   - `DynamicStateCache` + `LOAD_OP_CLEAR` fusion are live; keep GPL LTO offline-only; next cuts are RP splits and query flushes/frame.
5. **VRAM / GTT residency (`~7.4 GiB` VRAM):** use `--gpu-memory-audit` (`ZELDA_GPU_MEMORY_AUDIT=1`) immediately if VRAM climbs during movement/camera pans.
6. **Visual regression guard:** verify crisp Switch 2-faithful Kokiri Forest lighting, solid static geometry, zero 64×64 swapchain checkerboard tiles, and zero white grass before accepting batches. Verify unusual fog/haze (like Kokiri Forest's authored drifting ground mist) against Switch 2 reference footage before blaming texture transcoding.

Keep existing correctness contracts intact: real guest faults, exact byte visibility, original failure precedence, and physical retirement before storage reuse.
