## Problem

A completed fog-operation capture retained three exact 3D sampled image generations but omitted their texels because the input selector accepted only 2D and 2D-array views. Those missing values prevented analysis of the actual inputs to the forest fog pass.

## Change

Allow selected-operation sampled inputs to copy an exact native color 3D mip volume. Eligibility requires a guest 3D texture, native TYPE_3D view, single sample, COLOR aspect, matching mapped/native/view formats, no conversion or RGB expansion, and array layer zero with one layer.

Each selected subresource contains the whole mip depth. Checked row bytes, block rows, slice bytes and mip depth determine its payload charge. Metadata reports depth, strides, aspect and complete-volume scope.

The shared raw-image budget remains **64 MiB**, with at most **256 subresources**. Selected-operation inputs allow **16 image generations**; present ancestry retains **8**. Explicit omissions remain visible. The existing Vulkan full-depth readback, private pre-operation copies, submitted-batch coverage, physical completion and storage-fault validation retain ownership. No Vulkan or replay-owner behavior changes.

## Actual validation

Frozen Build42 (`39090080b86fa59951a4216eb47e2e6333974523`) built the release host and preparation tool successfully in 163.62 seconds. Its source includes this change and PR221; no isolated performance comparison is claimed.

Root-controlled Run43 reached the forest and completed one selected fog operation. The completion sidecar verified the private input and prior-target copies, immediate post-target copy, actual GPU completion and older storage-fault verdicts.

- All three missing **128 × 72 × 96** volumes were captured: one R16_SFLOAT volume (1,769,472 bytes) and two B10G11R11_UFLOAT_PACK32 volumes (3,538,944 bytes each).
- All **10 input generations / 10 subresources**, plus the target pair, totaled **54,990,848 bytes** within the unchanged shared budget.
- The only input omission was a sampled alias of the output; the actual output was captured separately before and after the operation. No binding metadata was omitted.
- Actual fragment source, pipeline, image generations, dimensions, strides and payload lengths were recorded. Root stopped the owned host with SIGTERM after capture completion; the runner exited cleanly.
- Formatting and `git diff --check` passed. Every touched handwritten Rust file remains below 500 lines. No synthetic test was added.

The bounded build/run evidence and private-artifact hashes are in `build/diagnostics/d3-operation-inputs-20261117/run43-validation.json`. Source ownership and the earlier capture budget are retained in `capture-contract.json` and `OWNERSHIP.md`.

## Limits

The forest still rendered with a white world/player despite the visible HUD. This PR validates the diagnostic route and makes no forest-correctness or FPS claim.

Copied volumes describe bound alternatives at the pre-operation cut. They do not identify executed descriptors, LODs, filtered samples or pixel contribution, and they do not recover the earlier compute producer's C0/C3 values. Frame-dump configuration changes persistent image sharing from startup, so Run43 is not a normal performance measurement.
