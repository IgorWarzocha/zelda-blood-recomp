## Problem

The captured loading attempt produced 26 cold graphics requests for 16 already observed fragment sources. After applying the actual device facts and existing canonicalization, their closest prepared variants differed only in sampled-image array capacity. Baking that capacity into the executable makes directory growth require another shader.

## Change

Add an explicit runtime sampled-image mode. Eligible sampled arrays use `OpTypeRuntimeArray`; sorted directory headers supply their actual bounds. The generated lookup checks header identity, extent, group size and returned element before access. Singleton, storage, buffer and sampler cardinalities remain exact.

## Expected result

The same typed shader can serve different live sampled-image occupancies while retaining exact live bounds and fault behavior. The mode is selected by the renderer after the remaining stack is integrated.

## Validation and dependency

Source inspection and whitespace checks only. The actual-input compiler/SPIR-V check has been prepared but not run. **Build6, GPU execution, forest progression and performance remain unvalidated.**

First patch above main `1d0ebd200a41590b86cf59cdc76195513a5d9a72`. The shader codec patch is required before a complete workspace build because this patch adds serialized struct fields.
