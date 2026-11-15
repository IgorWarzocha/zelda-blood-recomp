# Combined loading optimisation build

The frozen source at `5e6d83e2d517943617a8fa6befb0a92b1eed01f7`
(tree `cb5be570d3300dc048852376c9329fb55c094ef6`) built successfully on
`igor-server`. Its base is public main `a4b77189`, including the requested
loading baseline through `49bf89a` and the subsequently published pool fixes.

## Build

```sh
CARGO_TARGET_DIR=/home/igorw/Work/zelda-rust/build/cloud-loading-20261115-target \
CARGO_PROFILE_RELEASE_DEBUG=2 CC=clang CXX=clang++ \
cargo build --release --locked --offline -p host \
  --bin host --bin prepare-shaders --jobs 4
```

Inherited `C_INCLUDE_PATH` and `CPLUS_INCLUDE_PATH` were removed. The build ran
under the production quota helper with a 75 percent machine CPU allowance in
`zelda-loading-20261115.slice`. The target was a private reflink copy of the
existing server cache. Rust and Cargo were version 1.99.1.

Cargo exited zero after 71.95 seconds. Both release binaries are present and
their complete hashes and sizes are in `release-build-result.json`. The
producer reports the unchanged compiler identity
`e4b206bb83185576ec576bb7c4c8a4adb32b159ab538d19ba2fc8c7c672e99c1`.
The raw build log includes its warnings.

All tracked files and HEAD remained unchanged. Every proposed file hash was
checked against the frozen publication manifest. Touched Rust was formatted
on the server; changed Python modules compiled successfully; whitespace and
the 500-line source limit passed.

The initial post-build wrapper rejected two untracked Python bytecode files
from its own quota-helper imports. It did not detect a tracked-source change.
Those files were moved outside the source checkout, and source and binary
verification completed without rebuilding. The initial result is retained as
`release-build-initial-verification.json` alongside the completed result.

## Loading evidence

`variant-census.json` summarises the retained expensive fragment family:
23 current-compiler requests, 17 occupancies from 18 to 42 and seven
hardware-only sampler tables. Canonical sampler policy and capacities 32/64
reduce those captured inputs to two variants on the eligible heap route.
This is static captured-input analysis, not measured game loading performance.

The independent production transport comparison is retained under
`build/diagnostics/20261115-loading-transport-cloud/`. Its same four real cold
requests completed in 2457.319 ms with baseline transport and 647.490 ms with
the candidate, with byte-identical Rust-validated artifacts. That is server
SSH loopback transport, excluding desktop network latency and whole-game time.

No game was run for this change. Movie/menu/forest progression, executed shader
faults, crash correctness and frame rate remain with the local integrating
owner. Retained shader products do not encode every fixed-function driver
pipeline, so a previously unseen PSO can still be a live dependency.

## Integration

Apply the tools, shader, Vulkan and NVN PRs in that order. The code commits are
`8133d7d2`, `7634b8af`, `f021c98b` and `5e6d83e2`.
The commit adding this evidence changes only diagnostic files.

The local correctness work had uncommitted changes in
`nvn/src/native/replay/graphics/native/stages.rs` and
`nvn/src/native/replay/native_shader/AGENTS.md` at handoff. Reconcile those
overlaps when integrating; the cloud work did not edit the local working tree.
