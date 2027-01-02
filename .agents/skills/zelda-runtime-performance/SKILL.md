---
name: zelda-runtime-performance
description: "Read before investigating Zelda runtime performance or integrating performance PRs."
---

## Standard Forest validation (Herdr only)
Launch builds and runs via Herdr (`hc run --bg`, `hc wait`, `hc read`, `hc ls`), never shell waits or polling. Check `pgrep -af "build/blood/zelda|gamescope"` is clean after any interrupted run. Batch `ampere_spirv` edits into dedicated compiler waves so local shader/pipeline prep runs once per wave. Run `~/.blood/bin/blood check --all-errors && ~/.blood/bin/blood test ampere_spirv` before launching a benchmark.

`zelda` (`build/blood/zelda`, delegating dev commands to `build/blood/zelda-ctl` from `zelda_ctl/`) is the single entry point; `zelda --help` lists commands. Standard loop:

```bash
hc run --bg -- zelda bench --static         # build host (znver3, opt=3, ThinLTO), Forest on headless Gamescope, verdict + screenshots
hc run --bg -- zelda bench --static --no-build --gpu-stats --gpu-shaders --profile-cpu
hc run --bg -- zelda ab LIB_A LIB_B --rounds 2   # alternate two guest libraries
hc wait <id>                                # output ends with the verdict and baseline comparison
zelda pin                                   # only after accepting a run as the new reference
```

Use `--no-build`, `--paced`, `--seconds N`, `--native-code PATH`, and `--profile DIR` on `zelda bench`. Igor plays with plain `zelda` on his current workspace; benchmarks always use headless Gamescope.

## Match the workload

Use `zelda bench --static` on both revisions for a repeatable Forest comparison, or `zelda ab LIB_A LIB_B --rounds 2` to compare two guest libraries across alternating rounds that cancel thermal and clock drift.

1. Read `zelda verdict RUN` or `RUN/summary.txt`: `OK`, `DEGRADED` (inspect warnings such as low GPU `mclk` or high FPS variance), or `FAILED`. Use clean-window FPS, GPU busy ms/f, and GPU bubble ms/f for throughput. Never derive FPS from `game.err` by hand.
2. Run `zelda compare BASE CAND` on runs with matched display, flags, and camera workload. If the mean moves within noise or p10 worsens, repeat the candidate and refresh the baseline under the same conditions. Report work removed separately from FPS and pacing.
3. Inspect `window-*.webp` directly before accepting a batch. A sparse capture can reveal broken geometry but cannot establish smooth pacing.
4. Treat any `WARNING` line (low `mclk`, high variance, live compiles) as an unexplained anomaly until diagnosed.
5. Before opening or merging a performance PR, run `zelda report` on a clean unprobed `zelda bench --static` run and commit the updated `PERF-REPORT.md`.
6. For any `ampere_spirv` wave, run `~/.blood/bin/blood test ampere_spirv`, validate emitted SPIR-V with `spirv-val --target-env vulkan1.3 --scalar-block-layout`, and verify activation in live gameplay with `zelda bench --static --no-build --gpu-stats --gpu-shaders` (per-category Vulkan timestamps, render-pass cut reasons, barrier counts, and top per-shader GPU timestamps), keeping normal runs free of opt-in probe overhead.

## Regression & correctness guards
- **Startup:** zero live compiles only describes the visited route. Check prewarm coverage separately in `build/profile-blood/shaders/refused.txt`.
- **Memory:** optimise for frame time, not low RAM or VRAM usage. On the 16 GiB card, a rise during a pan with ample headroom needs no extra run. When diagnosing actual pressure, allocation failures, sustained growth across repeated work, or stalls linked to residency, inspect `gpu-samples.jsonl` and `zelda verdict` memory peaks alongside `game.err`.
- **Visual regression guard:** verify crisp Switch 2-faithful Kokiri Forest lighting, solid static geometry, zero 64×64 swapchain checkerboard tiles, and zero white grass before accepting batches. Verify unusual fog/haze (like Kokiri Forest's authored drifting ground mist) against Switch 2 reference footage before blaming texture transcoding.
- Keep existing correctness contracts intact: real guest faults, exact byte visibility, original failure precedence, and physical retirement before storage reuse.
