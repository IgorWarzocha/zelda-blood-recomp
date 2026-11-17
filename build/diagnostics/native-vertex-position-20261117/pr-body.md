## Problem

The authenticated Run43 fog vertex program declares and exports position X/Y only. Its original AST at +0xb0 writes those two components. The captured native SPIR-V has no position initializer and no Z/W stores. The applicable Vulkan heap rewrite changes only binding decorations, and this module has none.

The portable emitter already initializes position to (0,0,0,1), but a native exclusion skips that initializer.

## Change

Apply the existing entry initializer to native vertex programs too. Preserve Stage::Vertex and declared-position gating, the same initial value, and every later guest export. No generic varying or other stage initialization changes.

Source commit: 00d04c0b6bda5d5128316bde45cf6c2cbc3e983a. Source remains frozen.

## Evidence and actual validation

The bounded evidence under build/diagnostics/native-vertex-position-20261117/ authenticates the real source envelopes, SPH component mask, original stores, actual ABI/stage fingerprint and downstream Vulkan module path. Hookshot, Longshot and Lichii initialize VertexB position to (0,0,0,1). Their revisions and excerpts are retained. These references share translator ancestry; the default is reference-backed compatibility, not a direct console measurement or a claim made by the SPH document.

Build43 passed in 168.699 seconds at 5a862919e5646ac875fc8205f7b16714e09d06e2. The changed emitter produced compiler 9c3def923048b7f00f188527ad38ebb2c62bd7494ee4f5626239fdbe7ba4dfd2 through the ordinary identity owner; no identity/cache policy changed.

[The independently authenticated new prepared artifact](https://github.com/IgorWarzocha/zelda-rust-recomp/blob/c25d3b808bdf42d029da68c3b0e2d13de65be87d/build/diagnostics/run43-fog-d3-20261117/run47-position-product.json) contains all four initial position stores followed by unchanged guest X/Y stores. The exact retained request/source, new key, complete fingerprint, SPIR-V hash and equal interface/ProgramInfo are preserved. This establishes a produced cache artifact, not a separate runtime-selected-module or GPU-execution join.

Run47 used that new compiler and host e221ec172c1024faff9a14c145703fa4ba9c8006379e9543a073a5179d2865c1. Root observed the same unusable white player/world with forest HUD in window-956.png, SHA256 3597de1cf9eef4586bdf7b06d51c3ca172fe0acc1c21a3902d8fd5efbe6efa2a. Root sent SIGTERM; process disappearance was observed within about 8.007 seconds and runner exit was 0. The actual run did not establish visual correctness.

The new run47-validation.json records exact build/run/final-scene/stop hashes and bounded menu-meter context. No raw guest payloads, images, SPIR-V or logs are committed. Rustfmt and git diff --check passed; touched Rust remains 307 lines. No tests or synthetic inputs were used.

## Limits

Forest rendering remains broken. This PR does not claim a forest fix, performance improvement, stable 60 FPS, gameplay or A/V synchronization. Prepared output does not establish proprietary driver machine code or physical export values. Menu meter distributions are context, not a performance comparison for this change.
