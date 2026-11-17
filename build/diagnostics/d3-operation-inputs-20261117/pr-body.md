## Problem

The completed Run38 fog-operation capture retained three exact 3D sampled image generations but omitted their texels because the input selector accepted only 2D and 2D-array views. The recorded compute producer and the existing shader artifact do not establish those missing input values.

## Change

Allow **selected-operation sampled inputs** to copy an exact native color 3D mip volume. Eligibility requires a guest 3D texture, a native TYPE_3D view, one sample, COLOR-only aspect, matching guest-format mapping/native/view formats, no conversion or RGB expansion, and base array layer zero with one array layer.

Each selected 3D subresource contains the **whole mip depth**. Checked row bytes, block rows, slice bytes and mip depth determine the payload charge. Readback metadata reports depth, row/slice strides, aspect and whole-volume scope.

The shared raw budget stays **64 MiB** and the subresource limit stays **256**. Selected-operation inputs allow **16 image generations**; present ancestry retains **8**. Selection summaries, omissions and operation JSON expose the actual policy. At the recorded Run38 dimensions, the target pair and all ten input generations would total **54,990,848 bytes**; this is budget arithmetic from the closed capture, not a new capture result.

The existing Vulkan full-depth readback, immutable generation checks, private pre-operation copies, submitted-batch coverage, physical completion and storage-fault validation retain ownership. The selected color target and present ancestry stay color-only.

## Validation and limits

- Read the actual Run38 image/view/generation metadata and current readback owners.
- Formatted the touched Rust files and ran `git diff --check`; every touched handwritten Rust file is below 500 lines.
- **No build, shader compilation, synthetic test, game run or capture has been performed for this change.** Integration and actual GPU validation belong to the root agent.
- The added bytes describe bound input subresources, not executed descriptor/LOD selection, filtered samples or pixel contribution.
- This does not recover the earlier compute producer's C0/C3 operands, choose exposure values, or claim a forest/FPS improvement. Frame-dump configuration continues to alter ordinary image-sharing paths.

The bounded source/input proof is checkpointed at `c1a69d79f5eff7749d98021526808561a83bc2e0`, under `build/diagnostics/run38-fog-volume-source-20261117/`.

The source-only ownership and historical-budget receipt is retained in `build/diagnostics/d3-operation-inputs-20261117/{capture-contract.json,OWNERSHIP.md}`.
