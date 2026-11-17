## Problem

The captured loader prepared known shader sources but rediscovered cold products when sampled directories grew. Live plans, startup preparation and retained draw rebuilding need to agree on executable identity while retaining each draw's actual resources.

## Change

Select the runtime sampled mode for supported vertex/fragment heap paths. Build exact per-binding directory headers with the immutable live map, omit capacity padding in that mode, and use the shared policy in startup and retained preparation. Match products across eligible count changes while keeping source/type/declaration facts exact. Persist a product's representative request before whole-draw recipes reference it.

## Expected result

Previously observed typed products can serve later directory occupancies without another CPU artifact or an occupancy-only pipeline identity. This addresses the observed missing-product cause through a general preparation path.

## Validation and dependency

Depends on the ampere-spirv, shader and VK patches. Preserve main's PR120 pending-request capture and deferred interface reconstruction when applying the two overlapping files.

Input analysis joins all 26 captured cold requests to prior observed variants after count normalization. **The series has not been built or run; GPU correctness, actual reuse during play, forest loading and FPS remain unvalidated.**

## Captured validation evidence

Stacked on #135. Includes the capture-local real-input validation command and publication/interface notes. The command has not run. Publish only its result JSON and selected text logs; staged sources, binary requests, caches and emitted SPIR-V remain private.
