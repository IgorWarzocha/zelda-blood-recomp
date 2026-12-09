# Pipeline coverage redesign

Goal from `AGENTS.md`: an unvisited area must never make the player wait for compilation, and a missing pipeline must never crash the game. This is a starting brief for a fresh session, not a settled design.

## Where things stand (9 Dec 2026)

- **Shader stages are fully prepared offline.** Prewarm compiles every archive shader source (56,393 sources) and every run reports `stage_compiles=0`.
- **Whole graphics pipelines are learned by observation.** A pipeline is a stage set plus fixed-function state (vertex layout, render-target formats, blend, depth). Runs log `native.live_request` and `native.live_graphics_pso` receipts; `tools/observed_shader_selection.py` merges them into `build/profile-rust/shader-cache/native-source/observed-shader-roster.tsv`; the prewarm retained pass (`--prepare-pipelines`) builds them, and `prewarm_stage_libraries` in `host/src/graphics/guest_commands/render/pipelines/startup.rs` builds GPL stage libraries for roster entries.
- **The roster cap is gone (commit after `dab6f3565`).** It was 4096 rows and 8 per source, and it was full, so each run evicted older observations. Prewarm receipts already include the roster digest, so new observations get prepared before the next launch.
- **GPL fast-linking is live but cache-only.** `nvn/src/pipeline/gpl.rs` links four-part libraries; Forest runs show `fast_links == cache_only_links` (about 550). When a cache-only link misses, `host/src/graphics/pipeline_work.rs` enqueues a background driver compile and logs `native.live_graphics_pso`.
- **A live miss kills the frame loop.** `nvn/src/direct/recorder.rs` `draw_inner` fails with `graphics pipeline executable not ready` when the draw arrives before that compile finishes. Present stalls about 70 s and the game exits. Introduced with direct recording (`b0bc36741`); reproduces on every pan benchmark.

## Why not enumerate everything

Enumerating every stage combination times every state combination is the explosion Igor remembers (millions of candidates, hours of compiling, never finishing). The space is a product of independent axes, and almost all of it is never drawn. Any design must keep the prepared set proportional to what the game actually draws, or factor the product so each axis is prepared separately.

## Options

1. **Fix the miss path first (required by every option).** A pipeline that is not ready must not fail the draw. Either wait for the real compile result at the recorder (one visible hitch, correct output) or link an unoptimised GPL pipeline immediately and replace it with the optimised one when it lands. Report the event (`native.live_graphics_pso`, counted in the `zelda` verdict) instead of erroring.
2. **Fast-link on miss instead of cache-only.** GPL exists to make the product cheap: libraries are prepared per part (vertex input, pre-rasterisation, fragment shader, fragment output), so the prepared count is a sum over parts, not a product. On RADV an unoptimised fast-link of already-built libraries is sub-millisecond. First question for the new session: why does `gpl.rs` link with `cache_only = true`, and what does a non-cache-only fast-link cost on RADV 9070 XT for a Forest pipeline? If it is cheap, misses become free and only library coverage matters.
3. **Prepare libraries per part from archive data.** Pre-rasterisation and fragment-shader libraries depend only on stages plus a few state bits, so they can be built from archive inventory without observing the game. Vertex-input and fragment-output libraries are small fixed-function objects whose variety (formats, blend states) can be harvested from real runs cheaply.
4. **Converge the observed roster.** With the cap removed, record real routes (pan, walk, menus, cutscenes) so the roster approaches the full set for visited areas. Keep it keyed by exact receipts, never inferred hashes.
5. **Shader objects (`VK_EXT_shader_object`).** Removes pipelines entirely; all state is dynamic. Check RADV support and performance on RDNA 4 before considering; it would be a large rework of `nvn/src/pipeline` and the recorder.

## Suggested order for the new session

1. Fix the recorder miss path (option 1) and validate with `zelda bench` (pan on). Acceptance: no crash, the verdict lists the live compiles, FPS window clean.
2. Measure option 2: count misses, time a non-cache-only fast-link, decide whether misses can be served by fast-link immediately.
3. Decide between converging the roster (option 4) and per-part archive preparation (option 3) from what option 2 shows.

## Verification

- `zelda bench` with the pan must finish `RESULT OK` or `DEGRADED` for live compiles only, never `FAILED`.
- `zelda verdict` `Compiles` line: live pipelines should trend to zero across repeated pan runs once coverage converges.
- Read `zelda look` after each change; pipeline substitutions must not change pixels.
