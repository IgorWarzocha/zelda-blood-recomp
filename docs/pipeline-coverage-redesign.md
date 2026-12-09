# Pipeline coverage redesign (resolved)

Goal from `AGENTS.md`: an unvisited area must never make the player wait for compilation, and a missing pipeline must never crash the game.

## Root causes found

1. **Non-blocking executable lookup crashed live misses.** `nvn::Pipeline` stored `executable` in a `OnceLock` and `DirectRecorder` (`draw_inner`, `dispatch`, `dispatch_indirect`) failed immediately with `graphics pipeline executable not ready` whenever `DriverWork` queued a background compile.
2. **Shader-less GPL parts failed cache-only probes.** RADV checks `VK_PIPELINE_CREATE_2_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT` against the pipeline cache even for 0-shader `VertexInput`, `FragmentOutput`, and depth-only `FragmentShader` libraries. Passing `cache_only = true` to those parts turned new fixed-function state into false live misses even though creating them compiles no shaders.
3. **Static fragment shading rate broke archive fragment-shader coverage.** Every single live miss during a 360° Forest pan (25/25) was `part=fragment_shader` with `rate_op=Some(MIN)`. Archive prewarm prepared all ~51.5k base graphics stages (and 3×36.5k extra `rate_op` variants for `writes_shading_rate` pre-raster shaders), never fragment shaders with `rate_op != KEEP`. In RADV, `radv_graphics_state_key` only tracks a 1-bit `vrs_may_be_enabled` flag (set whenever `VK_DYNAMIC_STATE_FRAGMENT_SHADING_RATE_KHR` is enabled) and does **not** hash `VK_PIPELINE_CREATE_2_RENDERING_FRAGMENT_SHADING_RATE_ATTACHMENT_BIT_KHR` into the shader binary cache key.
4. **Stale roster entries.** `observed-shader-roster.tsv` kept ~2,010 graphics rows whose `.request` files no longer existed on disk, causing `prewarm_stage_libraries` to report `errors=2010`.

## Implemented architecture

- **Waitable executable slot (`nvn/src/pipeline.rs`, `nvn/src/direct/recorder.rs`).** Replaced `OnceLock` with `ExecutableSlot`: a single `Acquire` atomic load on the hit fast path, and a `Condvar` wait (with a `pipeline_wait` trace span) on live misses or cancellation/error publication. Live misses never crash the frame loop.
- **Direct creation for shader-less GPL parts (`nvn/src/pipeline/gpl.rs`).** `VertexInput`, `FragmentOutput`, and depth-only `FragmentShader` libraries build directly (`cache_only = false`, while `replay_cache_only` stays enforced inside `device_pipeline.rs`). GPL fast-linking (`link_device_graphics_libraries`) already skips compilation in RADV whenever all stage libraries carry binaries (`radv_skip_graphics_pipeline_compile`).
- **Dynamic fragment shading rate (`vk/`, `nvn/`, `host/`).** Enabled `VK_DYNAMIC_STATE_FRAGMENT_SHADING_RATE_KHR` on guest `PreRaster` and `FragmentShader` libraries and emitted `vkCmdSetFragmentShadingRateKHR` from `RasterDeclaration::encode` on changes.
  - `PreRasterKey` drops `rate_op`; `FsKey` tracks only `rate_attachment: bool` (so non-VRS passes retain GFX12 `walk_align8` and VRS passes stay Vulkan-spec valid), while both `rate_attachment` states hit the exact same single prewarmed RADV disk-cache binary.
  - `archive_libraries.rs` removes the 3× `rate_ops` multiplier (~109k redundant pre-raster compiles) while every prewarmed archive fragment shader now covers both VRS and non-VRS passes.
  - `host` pipeline keys canonicalize `rate_op` to attachment-present vs absent.
- **Roster pruning (`tools/observed_shader_selection.py`, `host/.../pipelines/startup.rs`).** Prune/skip graphics roster rows whose backing `.request` file no longer exists.

## Verification

- Pan benchmark (`20261209T173230.963009Z-performance`, pinned as baseline):
  - `RESULT OK` (exit 0), `35.90 ±0.3 FPS` over 47 s clean window, 360° pan completed in **2.81 s** (82 frames, zero stall).
  - `Compiles: 0 live (stage 0 pso 0 artifact 0 driver 0)`.
  - `nvn.gpl_stats: fast_links=653 stage_compiles=0 stage_mem_hits=460 stage_disk_hits=846 vi=2 fo=28 cache_only_links=653`.
  - `prewarm/retained.err`: `observed=1214 compiled=0 cached=1210 skipped=4 errors=0`.
  - Visuals verified against Switch 2 references via `zelda look`.
