---
name: debug-zelda-visuals
description: "Read before investigating Zelda visual, lighting, culling, or foliage rendering bugs with shader X-rays or SPIR-V inspection."
---

Goal: isolate visual bugs to their true SASS/SPIR-V, texture/memory, or NVN root cause against real Switch 2 references (`build/references/`).

## 1. Visual verification discipline
- Pair zoomed crop inspection with exact Python RGB / pixel-count measurements — never judge X-ray colors, text legibility, or shadow brightness by eyeballing alone.
- For periodic stripes, tile artifacts, or garbled dynamic text, measure exact column/row luminance in Python and check the period in both internal scene and final output resolution (`output / screenshot` scale) to pinpoint whether the defect originates before or after FSR/postprocess and match it to the owning compute shader, pitch-linear surface refresh, or tile stride.
- Re-verify any suspected shader or pass before changing production code; confirm the executed route actually loaded the modified shader or rebuild `build/blood/zelda` cleanly.

## 2. Shader X-ray isolation
- **Identify the drawing shader:** Inspect translated SPIR-V emitted by `ampere_spirv/` and `shader/` (disassemble with `spirv-dis --raw-id` so friendly names do not hide target IDs). Tag candidate fragment shaders with distinct solid RGB outputs (`Magenta`, `Cyan`, `Yellow`) during diagnosis to isolate which shader owns the defective pixels.
- **Detect depth-prepass vs color-pass mismatches:** If a defective mesh stays pure HDR white (often with a crisp 1px dark outline and bloom halo) even when its fragment shader is tagged Magenta, it is an unwritten HDR clear pixel exposed by a `VK_COMPARE_OP_EQUAL` depth test mismatch. Confirm by separately zeroing outputs (`OpSetMeshOutputsEXT 0 0`) on the color-pass mesh shader (turns all instances white) vs the depth-prepass mesh shader (eliminates all white pixels).
- **Check `OpSwitch` + subgroup ops early:** When culling or geometry pops on slight camera pans, check whether the task/mesh shader uses an `OpSwitch` loop containing `OpGroupNonUniform*` (`Ballot`/`IAdd`/`Shuffle`/`Any`) or `OpControlBarrier`, and check the subgroup size the renderer pins (`pins` in `render/src/variants.blood`).

## 3. Safe SPIR-V iteration and validation
- Validate every shader compiler change or patched SPIR-V module with `spirv-val --target-env vulkan1.4` (and `spirv-opt -O` when hand-patching SPIR-V).
- `build/profile-blood/shaders/` holds only the driver cache and preparation state, keyed on the host binary among other inputs. Rebuilding `build/blood/zelda` reruns preparation. Use a disposable profile dir (`build/profile-blood-*`) to isolate experiments.
- Batch validated fixes, revert all temporary X-ray or diagnostic edits, rebuild `build/blood/zelda` once, and qualify with a clean capture and inspected `window-*.webp` screenshots.
