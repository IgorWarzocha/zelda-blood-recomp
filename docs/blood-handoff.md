# Blood port handoff

Written 2026-12-25. Branch `blood`, local only: nothing has been pushed, it has no upstream and there is no PR.

## Goal

Igor's goal: "carry out the full, optimised blood port". Replace the live Rust runtime with Blood, keep `lifter` in Rust, then retire the Rust runtime crates. Acceptance is in the root `AGENTS.md`.

## Done

- The Blood host in `blood/` runs the game without the Rust runtime: intro movies, title menu, save screen and Forest.
- The last eight Forest runs all exited cleanly.
- Forest speed: static camera, uncapped, sound off, hidden window.

| State | Commit | Mean FPS |
|---|---|---|
| First complete Forest run | `5f4cb0c82` | 29.7 |
| Draw conditions compared in batches | `9ab7ddf04` | 58.9 |
| Memory questions answered off the render thread | `0414df637` | 63.0 |
| Next frame recorded behind the game's own event | `31221b8ca` | 76.4 |
| Fewer copies and lookups per draw | `5a0d18497` | 82.3 |
| Card fed when it runs dry, also mid-pass | latest code commit | 85.4 |
| Pinned Rust baseline | | 88.1 |

- Latest run: `build/diagnostics/20261225T210814.555389Z-performance`. Median 85.7, p10 83.0, min 81.0. Render thread 10.2 ms per frame, card 10.1 ms per frame.
- Rust baseline: `build/diagnostics/20261224T043627.439817Z-performance`.
- End-of-run pictures were viewed for the 58.9, 76.4, 82.3 and 85.4 runs and look right. No video was viewed.
- Menu and movie, uncapped: about 100 FPS, against about 94 for Rust.

## Not done

- Matching or beating Rust's 88 FPS in Forest.
- Forest with movement or camera pan. Every Blood Forest measurement used `--static`.
- Checks with a real pad and mouse, audible sound, a normal desktop window, the in-game menu and live settings.
- Gameplay acceptance with FSR on and presets matching the Rust baseline.
- Retiring the Rust runtime crates and `blood/ffi`.

## Open problems

- `a camera FSR does not understand` was logged once in each of two runs: `20261225T205157…` and the latest. It was not seen before the renderer began recording ahead. Cause not established. The renderer reads the camera from game memory while recording (`World.camera_bytes` in `blood/render/src/scene.blood`). Whether the game can still be writing it then has not been checked.
- 0 to 3 shaders per run are still translated during play. Startup preparation reports 197 refused.
- About 3 seconds at 1 to 3 FPS while the title loads. No thread is busy during it.
- Multisampled and converted textures cannot move between memory and image.
- The quality, balanced and performance FSR presets look softer.

## Measured in the last timing trace

Taken at 82 FPS, before the card was fed mid-pass:

- The game took about 9 to 10 ms to build a frame, starting only after the card finished the previous one. It waited 1.4 to 3.3 ms for that.
- The render thread was idle for about 1 to 2.6 ms between finishing one frame and receiving the next.
- Largest render thread costs, inclusive ms per frame: `Lane.draw` 6.3, `Inputs.prepare` 2.5, `Recorder.draw` 2.3, the Vulkan driver 1.8.

## Running it

- Check: `cd blood && ~/.blood/bin/blood check`. `check` can pass where the build still refuses.
- Forest benchmark, which also builds:
  `hc run --bg --no-parent --name zforest --cwd <repo> -- env TOTK_AUDIO=none python3 tools/zelda.py bench --blood --static`
- Results go to `build/diagnostics/<time>-performance`; a failed build is explained in its `build.log`. Only the five newest unpinned runs are kept.
- `python3 tools/zelda.py look latest` compares the picture with the baseline.
- `python3 build/tl2.py <run>/cpu-profile-private <fps>` gives time per thread and function.
- `build/frame-trace.diff` adds timing logs for pictures 6000 to 6005. It was made against `5a0d18497` and is not meant to be committed. Both files under `build/` are ignored by Git.
- `zelda pin` replaces the Rust baseline.

## What Igor has said

- The order of work is up to the agent; avoid having to redo things.
- Repeated Forest launches are fine. Getting in is not enough: it must not crash.

Development runs so far were hidden and silent, and used `build/profile-blood` rather than the real saves in `build/profile-rust`.

## Uncommitted

`.pi/agent-message-board.sqlite`, `-shm` and `-wal` are not from this work. Igor was asked whether Git may ignore them and has not answered.
