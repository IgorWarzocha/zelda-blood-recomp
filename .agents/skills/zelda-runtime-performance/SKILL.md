---
name: zelda-runtime-performance
description: "Read before investigating Zelda runtime performance or integrating performance PRs."
---

## Standard Forest validation (Herdr only)
Launch builds and runs via Herdr (`hc run --bg`, `hc wait`, `hc read`, `hc ls`), never shell waits or polling. Check `pgrep -af "target/release/host|gamescope"` is clean after any interrupted run. Batch `ampere-spirv` edits into dedicated compiler waves so local shader/pipeline prep runs once per wave.

`tools/zelda.py` (installed as `zelda`) is the single entry point; `zelda help` lists commands. Standard loop:

```bash
hc run --bg -- zelda bench          # build, Forest on the private display, pan, clean window, then profile + trace last
hc wait <id>                        # output ends with the verdict and, if pinned, the comparison against the baseline
zelda look                          # one contact sheet: candidate vs baseline vs Switch 2 references (read it)
zelda pin                           # only after accepting a run as the new reference
```

Runner flags go after `zelda bench --` (e.g. `--gpu-memory-audit`, `--record-video 12 --record-video-delay 5`); `--static`, `--no-build`, `--guest-detail`, `--switch-events` are bench options. Use the qualified default native guest unless A/B testing a candidate. Igor plays with plain `zelda` on his current workspace; benchmarks always use the private display.

Reading results:
1. Every `zelda` report opens with a `RESULT` line, and the exit code matches it: 0 OK, 3 DEGRADED (usable, read the warnings), 1 FAILED (run or measurement broken; fix it before any comparison), 2 NOT COMPARABLE. `zelda verdict` / `RUN/summary.txt` is the authority: clean-window FPS (mean ± 2 SE, p10), GPU gfx ms/f from the same window, per-thread user-CPU ms/f and on-CPU %, the `Bound` line, memory, live compiles, trace frame stats and warnings. Never hand-compute FPS from `game.err`, mix traced and untraced FPS, or compare runs the tool refuses as mismatched.
2. `zelda compare` judges deltas against the noise band and lists CPU role and leaf movers. A refusal means unlike configs (display, pan, flags); fix the run, don't `--force` it into a conclusion.
3. `zelda frames` gives the per-frame waterfall of the 120-frame traced window (wall, nvn GPU busy envelope, batches, waits by thread role); `zelda sql RUN "…"` answers anything else over normalised tables (`zelda sql` prints the schema). Prefer adding a column or query there over one-off parsers.
4. Read the `zelda look` sheet before accepting any batch. When diagnosing motion artifacts, record video and inspect `gameplay.mp4` via `read_file`.
5. Treat any `WARNING` line (schema drift, pan not executed, sparse GPU source, dropped records, live compiles) as a broken measurement until explained. When an emitter changes trace kinds, update `tools/zelda_trace.py` in the same change.
6. For any `ampere-spirv` wave, run `spirv-val --target-env vulkan1.3 --scalar-block-layout` on compiled `TKNSPV03` blobs in `native-products.sqlite` and verify the target execution mode / opcode (`EarlyFragmentTests`, zero `OpAtomicIAdd`/`OpKill`) actually activated in live shaders before assuming the optimization fired.

## Regression & correctness guards
- **VRAM / GTT residency:** run `--gpu-memory-audit` (`ZELDA_GPU_MEMORY_AUDIT=1`) immediately if VRAM climbs during movement/camera pans instead of guessing.
- **Visual regression guard:** verify crisp Switch 2-faithful Kokiri Forest lighting, solid static geometry, zero 64×64 swapchain checkerboard tiles, and zero white grass before accepting batches. Verify unusual fog/haze (like Kokiri Forest's authored drifting ground mist) against Switch 2 reference footage before blaming texture transcoding.
- Keep existing correctness contracts intact: real guest faults, exact byte visibility, original failure precedence, and physical retirement before storage reuse.
