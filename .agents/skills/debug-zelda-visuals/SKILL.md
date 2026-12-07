---
name: debug-zelda-visuals
description: "Read before investigating Zelda visual, lighting, culling, or foliage rendering bugs with shader X-rays, .spv-cache overlays, or recorded route replays."
---

Goal: isolate visual bugs to their true SASS/SPIR-V or NVN root cause against real Switch 2 references (`build/references/`), never `/home/igorw/Work/zelda-pc`.

## 1. Visual verification discipline
- Pair zoomed crops inspected via `read_file` with exact Python RGB / pixel-count measurements — never judge X-ray colors or shadow brightness by eyeballing alone.
- For periodic stripes or tile artifacts, measure exact column/row luminance in Python and check the period in both internal scene and final output resolution (`output / screenshot` scale) to pinpoint whether the defect originates before or after FSR/postprocess and match it to the owning compute shader's tile stride.
- Re-verify any suspected shader/pass before changing production code; confirm the executed route actually loaded the modified shader.

## 2. Shader X-ray isolation
- **Identify the drawing shader:** Tag candidate fragment shaders with distinct solid RGB outputs (`Magenta`, `Cyan`, `Yellow`) via `TKNSPV03` `.spv-cache` overlays. Pass `--raw-id` to `spirv-dis` when doing automated `OpStore` color-tagging so friendly names do not hide target IDs.
- **Detect depth-prepass vs color-pass mismatches:** If a defective mesh stays pure HDR white (often with a crisp 1px dark outline and bloom halo) even when its fragment shader is tagged Magenta, it is an unwritten HDR clear pixel exposed by a `DepthCompareOp = EQUAL` mismatch. Confirm by separately zeroing outputs (`OpSetMeshOutputsEXT 0 0`) on the color-pass mesh shader (turns all instances white) vs the depth-prepass mesh shader (eliminates all white pixels).
- **Check `OpSwitch` + subgroup ops early:** When culling or geometry pops on slight camera pans, check whether the task/mesh shader uses an `OpSwitch` loop containing `OpGroupNonUniform*` (`Ballot`/`IAdd`/`Shuffle`/`Any`) or `OpControlBarrier`.

## 3. Safe `.spv-cache` overlay iteration (before rebuilding `host`)
- Keep `target/release/host` and `native-products.sqlite` untouched while iterating on `ampere-spirv` hypotheses.
- **Never** generate live game overlays with the standalone `ampere-spirv native` CLI — it omits live `Specialization` descriptor bindings (`Binding 1792/1793/2047`, dynamic offsets, fault capture). Use `prepare-shaders --graphics-requests` inside an unshared tmpfs overlay over `build/profile-rust/shader-cache/native-source`, or patch the existing `TKNSPV03` artifact in place, and verify descriptor bindings match the baseline before running.
- Validate every overlay with `spirv-val --target-env vulkan1.4` (and `spirv-opt -O` when hand-patching SPIR-V).
- Record exact overlay file paths in a manifest (e.g. `/tmp/*_overlays.txt`) and delete them with `xargs -a ... rm -f` immediately after each run. Avoid `rm -f native-artifacts/*.spv-cache` — legacy loose files in `native-artifacts/` can overflow shell `ARG_MAX`.
- Batch all validated fixes, revert all temporary diagnostic edits, then rebuild `host` + `prepare-shaders` once and prepare observed route shaders with `tools/run_prewarm.py` (or `tools/prepare-pipelines-offline.py`) before final qualification.

## 4. Replaying recorded gamepad takes
- `run_retention.py` prunes older source runs, which can break strict baseline replay checks on older takes in `build/gamepad-routes/`. For diagnostic A/B replays against a take's `npad-publication.tsv`, keep `strict` timing on leg 1 (reliable title-screen load) and non-strict sequential replay on legs 2+ so FPS or visual changes do not abort the capture.
