# Rules

Working notes for agents that have no better owner yet. Keep entries short, delete them once resolved, and move durable guidance into the owning skill or nested `AGENTS.md`.

## Pending changes

- **Live pipeline miss kills the frame loop.** When a graphics pipeline is not in the driver cache, `host/src/graphics/pipeline_work.rs` enqueues a background compile, but `nvn/src/direct/recorder.rs` (`draw_inner`) then fails with `graphics pipeline executable not ready` instead of waiting for the real compile result. Present stalls ~70 s and the game exits. Introduced with direct recording (`b0bc36741`); reproduces on every `zelda bench` with the pan. Blocks pan benchmarks and turning the camera in normal play. First step in `docs/pipeline-coverage-redesign.md`.
- **Pipeline coverage needs a design.** The observed roster cap is removed, but coverage still depends on having seen a pipeline. See `docs/pipeline-coverage-redesign.md`.
- **Pan length is time-based in practice.** `present.counter` updates at 1 Hz, so `--pan-360` holds about 2 s whatever the FPS. If the game rotates per frame, the final heading shifts with FPS. Check the `zelda look` sheet before trusting pan comparisons across large FPS changes.
