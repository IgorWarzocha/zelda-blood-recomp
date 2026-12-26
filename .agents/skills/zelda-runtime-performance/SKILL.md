---
name: zelda-runtime-performance
description: "Read before investigating Zelda runtime performance or integrating performance PRs."
---

## Standard Forest validation (Herdr only)
Launch builds and runs via Herdr (`hc run --bg`, `hc wait`, `hc read`, `hc ls`), never shell waits or polling. Check `pgrep -af "build/blood/zelda|gamescope"` is clean after any interrupted run. Batch `blood/ampere_spirv` edits into dedicated compiler waves so local shader/pipeline prep runs once per wave. Run `cd blood && ~/.blood/bin/blood check --all-errors && ~/.blood/bin/blood test ampere_spirv` before launching a benchmark.

`tools/zelda.py` (installed as `zelda`) is the single entry point; `zelda help` lists commands. Standard loop:

```bash
hc run --bg -- zelda bench          # build, Forest on the private display, pan, clean window, then profile + trace last
hc wait <id>                        # output ends with the verdict and, if pinned, the comparison against the baseline
zelda look                          # one contact sheet: candidate vs baseline vs Switch 2 references (read it)
zelda pin                           # only after accepting a run as the new reference
```

Runner flags go after `zelda bench --` (e.g. `--gpu-memory-audit`, `--record-video 12 --record-video-delay 5`); `--static`, `--no-build`, `--guest-detail`, `--switch-events` are bench options. Use the qualified default native guest unless A/B testing a candidate. Igor plays with plain `zelda` on his current workspace; benchmarks always use the private display.

## Match the workload

Use `zelda bench --static` on both revisions for a repeatable Forest comparison. Run the pan separately for movement, residency and visual checks. The clean window starts **after** the pan settles. Two completed pans can leave different scenery on screen. Check draws per frame and `zelda look CAND --vs BASE` even when the ranges overlap.

1. Read `zelda verdict RUN` or `RUN/summary.txt`: 0 OK, 3 DEGRADED (inspect warnings), 1 FAILED. Use clean-window FPS and GPU gfx ms/f for throughput. CPU samples and traced waits explain the work in their own windows. Never derive FPS from `game.err`.
2. Run `zelda compare BASE CAND`. Exit 2 means not comparable. Match the display, flags and camera workload rather than using `--force`. If the mean moves within noise or p10 worsens, repeat the candidate and refresh the baseline under the same conditions. Check host hashes. Report work removed separately from FPS and pacing. The p10 is for sampled FPS intervals, not individual frame times.
3. `zelda frames RUN` shows the slowest traced frames. Add `--all` to compare them with steady frames. Use `zelda sql RUN` for the schema and extend `tools/zelda_trace.py` before adding a separate parser.
4. Inspect the contact sheet before accepting a batch. For motion, inspect `gameplay.mp4` directly or decode a sequence of frames inside the run directory. Check `effective_fps` in `video-capture.json`. A sparse capture can reveal broken geometry but cannot establish smooth pacing.
5. Treat any `WARNING` line (schema drift, pan not executed, sparse GPU source, dropped records, live compiles) as a broken measurement until explained. When an emitter changes trace kinds, update `tools/zelda_trace.py` in the same change.
6. For any `blood/ampere_spirv` wave, run `~/.blood/bin/blood test ampere_spirv`, validate emitted SPIR-V with `spirv-val --target-env vulkan1.3 --scalar-block-layout`, and verify activation in live gameplay with opt-in `ZELDA_GPU_SHADER_STATS=1` (per-shader GPU timestamps, word count, wave32, control flow, `gwrites`, `early_z`) and `ZELDA_GPU_STATS=1` (render-pass cut reasons, barrier counts, idle gaps) — keeping normal runs free of opt-in probe overhead.

## Regression & correctness guards
- **Startup:** zero live compiles only describes the visited route. Check prewarm coverage separately. A reused receipt can still report incomplete coverage.
- **Memory:** optimise for frame time, not low RAM or VRAM usage. On the 16 GiB card, a rise during a pan with ample headroom needs no extra run. Use `--gpu-memory-audit` for actual pressure, allocation failures, sustained growth across repeated work or stalls linked to residency. Compare live bytes by site and memory type with `gpu-samples.jsonl`. `total_vma_live` spans memory types and is not resident VRAM.
- **Visual regression guard:** verify crisp Switch 2-faithful Kokiri Forest lighting, solid static geometry, zero 64×64 swapchain checkerboard tiles, and zero white grass before accepting batches. Verify unusual fog/haze (like Kokiri Forest's authored drifting ground mist) against Switch 2 reference footage before blaming texture transcoding.
- Keep existing correctness contracts intact: real guest faults, exact byte visibility, original failure precedence, and physical retirement before storage reuse.
