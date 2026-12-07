---
name: zelda-runtime-performance
description: "Read before investigating Zelda runtime performance or integrating performance PRs."
---

## Standard Forest validation command (Herdr only)
Launch builds and runs via Herdr (`hc run --bg`, `hc wait`, `hc read`, `hc get`, `hc ls`), never shell waits or polling. Check `pgrep -af "target/release/host|gamescope"` is clean after any interrupted run. Batch `ampere-spirv` edits into dedicated compiler waves so local shader/pipeline prep runs once per wave.

`tools/run-game.py` defaults to `radv_cooperative_matrix2_nv=true` and uncapped gameplay CPU (`--cpu-limit 100`), and `tools/profile_causal.py` defaults to unprivileged sampling with auto-detected `~/.local/bin/perf-zelda-unwind` (`libunwind`). Standard Forest launch:

```bash
ADDR=$(hc run --bg -- python3 tools/profile_causal.py --forest | python3 -c "import sys,json; print(json.load(sys.stdin)['address'])") && echo "Launched $ADDR" && hc wait --timeout 300 "$ADDR"
```

Pass extra runner flags via `--launch` / `--` (e.g. `--gpu-memory-audit` for 5s VMA site snapshots in `game.err`, or `--record-video 12 --record-video-delay 5`). Use the qualified default native guest unless A/B testing a candidate. Watch for physical gamepad stick drift on headless runs when comparing static vs walking VRAM/FPS.

Always check after each run:
1. Untraced steady-state FPS (`game.err` `present.counter` deltas for `t >= 105s`, 10s buckets) — watch whether `perf record` overlaps the middle 30s of the 60s window and dips those buckets.
2. Traced FPS + spans (`report-exit-frame_causal.txt` + `frame-causal.tsv` span totals) and **matched camera angle / draw count** (`rp_cont` + minimap heading in `window-*.webp`): `profile_causal.py --forest` can finish the 360° pan facing the Kokiri House vs the open Forest valley with very different draw counts; never compare unmatched angles.
3. Latest steady-state screenshot (`window-*.webp` via `read_file`) to confirm crisp rendering. When diagnosing visual/motion artifacts after Forest load, pass `-- --record-video 12 --record-video-delay 5` and inspect `gameplay.mp4` directly via `read_file`.
4. `cpu-profile-private/samples.txt` per-role leaf and inclusive breakdown.
5. For any `ampere-spirv` wave, run `spirv-val --target-env vulkan1.3 --scalar-block-layout` on compiled `TKNSPV03` blobs in `native-products.sqlite` and verify the target execution mode / opcode (`EarlyFragmentTests`, zero `OpAtomicIAdd`/`OpKill`) actually activated in live shaders before assuming the optimization fired.

## Regression & correctness guards
- **VRAM / GTT residency:** run `--gpu-memory-audit` (`ZELDA_GPU_MEMORY_AUDIT=1`) immediately if VRAM climbs during movement/camera pans instead of guessing.
- **Visual regression guard:** verify crisp Switch 2-faithful Kokiri Forest lighting, solid static geometry, zero 64×64 swapchain checkerboard tiles, and zero white grass before accepting batches. Verify unusual fog/haze (like Kokiri Forest's authored drifting ground mist) against Switch 2 reference footage before blaming texture transcoding.
- Keep existing correctness contracts intact: real guest faults, exact byte visibility, original failure precedence, and physical retirement before storage reuse.
