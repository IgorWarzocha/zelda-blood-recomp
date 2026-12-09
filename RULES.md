# Rules

Working notes for agents that have no better owner yet. Keep entries short, delete them once resolved, and move durable guidance into the owning skill or nested `AGENTS.md`.

## Pending changes

- **Live pipeline miss kills the frame loop.** When a graphics pipeline is not in the driver cache, `host/src/graphics/pipeline_work.rs` enqueues a background compile, but `nvn/src/direct/recorder.rs` (`draw_inner`) then fails with `graphics pipeline executable not ready` instead of waiting for the real compile result. Present stalls ~70 s and the game exits. Introduced with direct recording (`b0bc36741`); reproduces on every `zelda bench` with the pan. Blocks pan benchmarks and turning the camera in normal play.
- **Observed pipeline roster is a revolving door.** `tools/observed_shader_selection.py` caps the roster at 4096 rows and 8 per source; it is full, so each run's new observations evict older ones and prepared coverage never converges. Shader stages are fully prepared from game archives (`stage_compiles=0`); whole graphics pipelines (stages plus fixed-function state) are only known once observed. Meeting "an unvisited area must not wait" needs a coverage design (sizing from real demand, or fast-linking from prepared pipeline libraries), not a bigger cap alone.
- **Pan length is time-based in practice.** `present.counter` updates at 1 Hz, so `--pan-360` holds about 2 s whatever the FPS. If the game rotates per frame, the final heading shifts with FPS. Check the `zelda look` sheet before trusting pan comparisons across large FPS changes.
