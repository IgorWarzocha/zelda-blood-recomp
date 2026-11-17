# Selected-operation D3 input ownership

Source checkpoint: `3267201599713bcd564d14fe04a243a3b14bc72b`, based on `f45e72dda687ce5c3493acf61aba5ea674579d0e`. PR220 is an NVN-only diagnostic change. This document records the original source review; actual Build42 / Run43 validation is in run43-validation.json.

## Why this scope

The closed Run38 fog operation retained three exact 128×72×96 sampled views but omitted their texels. Its seven copied input generations and before/after target pair used 46,143,488 bytes. The two packed HDR volumes and one R16 volume add 8,847,360 bytes, for 54,990,848 bytes at those historical dimensions. This arithmetic supports a bounded capture plan; it does not claim a later capture has these same resources.

The current eight-generation limit cannot hold all ten historical inputs. OperationSampled now explicitly allows sixteen; ColorOnly and present ancestry keep eight. The complete capture still shares 64 MiB and 256 subresources. Limits, unsupported views and incomplete views remain visible.

## Exact shape and format

Only an operation's sampled native COLOR TYPE_3D view can enter the new route. The guest texture must also be 3D, single-sample and nonempty. Its mapped native format must equal the actual storage and view format. Conversion and expanded-RGB representations are excluded. The array-layer range must be exactly zero plus one layer. Absolute mip bounds retain their existing validation.

A selected subresource is one **complete mip volume**. The depth shrinks with that absolute mip. Checked native row bytes, block rows and mip depth determine the byte count before any copy request is recorded. The sidecar includes width, height, depth, row bytes, slice bytes, aspect and full-volume scope. Native blocks remain tightly packed in X/Y/Z order; sampling/filtering/swizzles are not applied.

## Existing physical authority

The replay capture owner constructs the NativePipeline snapshot and checks exact native generations before recording its private input copies. The prior-target copy joins those inputs before the selected draw. An immediate post-target copy follows the draw. Both recordings must belong to a covering submitted batch.

The existing Vulkan readback already supports TYPE_3D with one array layer. It validates the physical image, aspect, initialized subresource and transfer usage, uses the full mip depth in the copy extent and byte size, and retains its private staging owner through completion. The selected-operation finisher waits for actual completion, validates older storage faults and preserves the output-generation check before exposing bytes. Every returned input must match the selected full payload length.

No Vulkan or replay-owner code changes. The only edit in `producer/operation.rs` updates its qualification comment; the generation and size guards are unchanged.

## What this will not prove

These are bound sampled alternatives at the pre-fog operation cut. The copy does not identify a shader's executed descriptor, LOD, filtered sample or pixel contribution. It does not recover the earlier compute producer's original C0/C3 operands. Frame-dump configuration still disables ordinary persistent image sharing from startup, so this is a correctness capture rather than a performance run.

Actual validation remains with the integrating owner: build the frozen source, capture one selected real fog operation, require its completed physical/fault sidecar, authenticate current program fingerprints, and compare the exact dimensions/strides/payload lengths without assigning old image IDs to the new run.
