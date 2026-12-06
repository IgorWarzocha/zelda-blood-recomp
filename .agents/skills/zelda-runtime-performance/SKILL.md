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
Post-Wave-13 baseline (`6001ba664`: `25.63` peak / `24.8–25.2` steady / `20.91` 360° pan / `21.16` traced FPS, `~7.2 GiB` VRAM, `stage_compiles=0`, `fw=0.52 MB/f`):
1. **Serial CPU chokepoints (`nvn-queue-progr ~30–32 ms/f` on 1 thread = hard ~31 FPS ceiling):**
   - Two-pass double-recording with a serial choke in the middle: `nvn-record-*` builds intermediate Rust ASTs during `command_chunk` (`117–135 ms/f`), then serial `nvn-queue-progr` walks alias planes/intervals (`8–12 ms/f`) and predicates (`4–5 ms/f`), re-dispatches `ordered_encoding`, and blocks inside `nvn_issue(submit)` (`13–19 ms/f`).
   - `nvn-prepare-q1` drains all chunks of Command List A before dispatching Command List B, stranding idle workers on straggler tails.
2. **Aggregate `nvn-record-*` (`117–135 ms/f` across 8C/16T, only `2.4%` `libvulkan_radeon`):**
   - Per-draw 6-layer Rust object churn (`DrawTemplate` → `CapturedBanks`/`Inputs` → `Selections` → `CachedPacket`/`ThreadWindows` → `AliasPoints`/`Plan::build` → `libjemalloc`). Collapse whole layers into a flat per-chunk arena / fast-path draw capture rather than tuning micro-caches.
3. **GPU wall (`GPU batch busy ~23.7–26.9 ms/f` depending on angle → target `<16.6 ms/f`):**
   - `DynamicStateCache` + `LOAD_OP_CLEAR` fusion cleanly saved `-1.25 ms/f`; offline prewarmed GPL LTO saved `-1.2 ms/f` (must not run live); remaining cuts are `~120` RP cuts and `~26` query flushes/frame.
4. **VRAM / GTT residency (`~7.2 GiB` VRAM):** use `--gpu-memory-audit` (`ZELDA_GPU_MEMORY_AUDIT=1`) immediately if VRAM climbs during movement/camera pans instead of guessing.
5. **Visual regression guard:** verify crisp Switch 2-faithful Kokiri Forest lighting, solid static geometry, zero 64×64 swapchain checkerboard tiles, and zero white grass before accepting batches. Verify unusual fog/haze (like Kokiri Forest's authored drifting ground mist) against Switch 2 reference footage before blaming texture transcoding.

Keep existing correctness contracts intact: real guest faults, exact byte visibility, original failure precedence, and physical retirement before storage reuse.
