## Why

Draw preflight computes the images that overlap an attachment and require the native feedback layout. A successful draw immediately computes that same set again, before changing any packet bindings or view geometry.

## Change

Carry the fresh feedback-image vector in ResolvedDraw. Descriptor validation borrows that vector, then the same draw moves it into the existing layout, rendering-scope and transition paths.

This removes one duplicate feedback scan per successful draw. It adds no cache across draws. Every resource, descriptor, overlap, sampler and dynamic-state check remains, as do access declarations, write tracking and physical retirement.

## Validation

Root reviewed the producer and every consumer. The two original scans observe the same packet and view catalogue, with only shared-borrow validation between them. Scoped rustfmt and git diff --check pass; the three Rust files are below 500 lines. No synthetic tests were added.

The existing Options profile recorded 4.062 seconds in the broader draw-record owner over a 40-second window. It does not isolate this scan or predict a frame-rate gain. The combined desktop build and real game validation are pending.

Source ownership is recorded in build/diagnostics/draw-feedback-proof-20261117/source-ownership.json.
