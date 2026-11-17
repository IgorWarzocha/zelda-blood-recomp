## Why

Draw preflight computes the images that overlap an attachment and require the native feedback layout. A successful draw immediately computes that same set again, before changing any packet bindings or view geometry.

## Change

Carry the fresh feedback-image vector in ResolvedDraw. Descriptor validation borrows that vector, then the same draw moves it into the existing layout, rendering-scope and transition paths.

This removes one duplicate feedback scan per successful draw. It adds no cache across draws. Every resource, descriptor, overlap, sampler and dynamic-state check remains, as do access declarations, write tracking and physical retirement.

## Validation

Root reviewed the producer and every consumer. The two original scans observe the same packet and view catalogue, with only shared-borrow validation between them. Scoped rustfmt and git diff --check passed; the three Rust files remain below 500 lines. No synthetic tests were added.

Desktop Build41 passed on source 4ed865f2, with exactly these three Rust changes relative to Build40. The frozen host completed normal Run42 through Options, returned title and the Kokiri Forest load. Root then sent an identity-checked SIGTERM after observing the existing white-world/player failure; the controller ended with exit 0.

The ordinary rolling guest-present meter had a 42.2 FPS median in the 71.187-second Options period (69 interior readings, 35.1–44.1, all below 60). The returned title median was 74.6 FPS over 35.606 seconds (33 readings, 72.4–75.3). These are bounded overlapping meter readings, not an isolated A/B, exact per-frame stability, scanout or A/V acceptance. Neither user acceptance goal is solved by this patch.

The existing Options profile had 4.062 seconds in the broader draw-record owner over 40 seconds. It does not isolate the removed scan, establish activation/cardinality or predict an FPS gain. No isolated performance gain is claimed.

The closed Run42 log contains no post-preparation literals for required cold compilation, suspended native compilation, driver memory-credit waits, coherence faults, native_access_missing or panic. This is log presence, not exhaustive readiness or cost attribution.

Source ownership and the actual build/run identities, explicit scene bounds, input events, failed forest observation, stop receipt and private artifact hashes are in build/diagnostics/draw-feedback-proof-20261117/{source-ownership,run42-validation}.json.
