## Problem

Persisted graphics requests must preserve the exact live array counts for device fallback, while equivalent heap shaders should share a compiler artifact. Using the same representation for both caused the captured capacity changes to miss already prepared products.

## Change

Serialize the explicit runtime mode and required runtime-array feature. Introduce graphics-request schema `TKNGFX04`, retaining readers for schemas 1–3. Keep actual counts in requests and canonicalize eligible multi-element sampled-array counts only inside the explicit runtime artifact mode. Current-device reconstruction clears the retained mode before the renderer selects its route.

## Expected result

Different observed occupancies can resolve to one normal artifact key without discarding the counts needed by a later static descriptor-set route. The emission identity changes with the ABI implementation, separating old artifact payloads.

## Validation and dependency

Depends on the ampere-spirv patch. Source/codec inspection and whitespace checks only; the real-request equality check is prepared, not executed. **Build6 and GPU behavior remain unvalidated.** The compiler identity change requires new native artifacts; this is not evidence of a warm startup improvement.
