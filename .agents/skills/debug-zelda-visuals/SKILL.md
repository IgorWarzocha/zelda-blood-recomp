---
name: debug-zelda-visuals
description: "Read before investigating Zelda visual, lighting, culling, or foliage rendering bugs with shader X-rays, SPIR-V inspection, or recorded route replays."
---

Goal: isolate visual bugs to their true SASS/SPIR-V, texture/memory, or NVN root cause against real Switch 2 references (`build/references/`).

## 1. Visual verification discipline
- Pair zoomed crops inspected via `read_file` with exact Python RGB / pixel-count measurements — never judge X-ray colors, text legibility, or shadow brightness by eyeballing alone.
- For periodic stripes, tile artifacts, or garbled dynamic text, measure exact column/row luminance in Python and check the period in both internal scene and final output resolution (`output / screenshot` scale) to pinpoint whether the defect originates before or after FSR/postprocess and match it to the owning compute shader, pitch-linear surface refresh, or tile stride.
- Re-verify any suspected shader or pass before changing production code; confirm the executed route actually loaded the modified shader or rebuild `build/blood/zelda` cleanly.

## 2. Shader X-ray isolation
- **Identify the drawing shader:** Inspect translated SPIR-V emitted by `blood/ampere_spirv/` and `blood/shader/` (disassemble with `spirv-dis --raw-id` so friendly names do not hide target IDs). Tag candidate fragment shaders with distinct solid RGB outputs (`Magenta`, `Cyan`, `Yellow`) during diagnosis to isolate which shader owns the defective pixels.
- **Detect depth-prepass vs color-pass mismatches:** If a defective mesh stays pure HDR white (often with a crisp 1px dark outline and bloom halo) even when its fragment shader is tagged Magenta, it is an unwritten HDR clear pixel exposed by a `DepthCompareOp = EQUAL` mismatch. Confirm by separately zeroing outputs (`OpSetMeshOutputsEXT 0 0`) on the color-pass mesh shader (turns all instances white) vs the depth-prepass mesh shader (eliminates all white pixels).
- **Check `OpSwitch` + subgroup ops early:** When culling or geometry pops on slight camera pans, check whether the task/mesh shader uses an `OpSwitch` loop containing `OpGroupNonUniform*` (`Ballot`/`IAdd`/`Shuffle`/`Any`) or `OpControlBarrier`, and verify uniform subgroup wave size (`subgroupSize = 64` on RDNA 4).

## 3. Safe SPIR-V iteration and validation
- Validate every shader compiler change or patched SPIR-V module with `spirv-val --target-env vulkan1.4` (and `spirv-opt -O` when hand-patching SPIR-V).
- Keep shader-cache experiments isolated in a disposable profile dir (`build/profile-blood-*`) or clear stale cached entries under `build/profile-blood/shader-cache/` when changing SPIR-V emission so you never benchmark or inspect stale pre-edit binaries.
- Batch validated fixes, revert all temporary X-ray or diagnostic edits, rebuild `build/blood/zelda` once, and qualify with a clean capture and inspected `window-*.webp` screenshots.

## 4. Replaying recorded gamepad takes
- `run_retention.py` prunes older source runs, which can break strict baseline replay checks on older takes in `build/gamepad-routes/`. For diagnostic A/B replays against a take's `npad-publication.tsv`, keep `strict` timing on leg 1 (reliable title-screen load) and non-strict sequential replay on legs 2+ so FPS or visual changes do not abort the capture.
