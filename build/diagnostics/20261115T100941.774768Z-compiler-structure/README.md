# Native loading architecture evidence

This directory records server measurements and the existing game trace used for
three architectural loading changes. It contains no game inputs, shader source
bytes, compiled shader caches or private visibility data.

## Baseline and scope

The starting point is main `e87b299b680beab29278175a158ac816f569cd31`.
The source of the game trace is
`build/diagnostics/20261115T033518.951288Z-load`, captured at
`e02d429ef062392ee50f9b749c5b566f5e69205b`. The only source difference between
those revisions is `RUNTIME-EVIDENCE.md`, so its frozen compiler is the baseline.

The preceding transport/cache optimisations are already present. This work
preserves them and addresses generated-code expansion, serial discovery of future
compilation, and avoidable native pipeline permutations.

## Actual captured shader

The selected 45,312-byte fragment request is
`e47d50821b3df947b002e25602a39df7224b3de6a216e619590f59eb25a28fdb`.
It took 7,329 ms in the source run, including the live request path. The comparison
below measures that same source and exact specialisation through the production
server lease, memory admission, optimisation and validation in empty private
artifact caches. The CLI target remains `32 1 1 1 1` and optimisation remains on.
Only the compiler-identity header of the captured request is retargeted.

| Metric | Baseline | Shared helpers | Shared helpers and dispatch regions |
| --- | ---: | ---: | ---: |
| Artifact compilation, ms | 6,412 | 4,358 | 2,962 |
| Optimiser, ms | 6,335 | 4,288 | 2,889 |
| Input SPIR-V words | 490,414 | 240,795 | 384,548 |
| Output SPIR-V words | 648,061 | 507,430 | 337,200 |
| OpPhi instructions | 50,997 | 50,288 | 15,595 |
| OpPhi words | 372,211 | 367,250 | 124,399 |
| Cold transport completion, ms | 6,765.963 | 4,700.454 | 3,309.927 |
| Rust artifact validation, ms | 150.685 | 148.161 | 134.639 |

The final candidate compiled 2.16 times as fast and produced 47.97% fewer output
words. Its interface/program metadata, source, ABI, target and exact specialisation
match the baseline. Full SPIR-V input/output validation and complete Rust artifact
validation passed. The differing artifact fingerprints and compiler identities
are expected because emission changes.

The baseline was measured once. Static inspection of the first candidate found
that 72.4% of its output words were OpPhi instructions. A second candidate targeted
that concrete expansion and reused the already recorded baseline. The combined
measured request and validation phases for all three cases total 15.21
seconds, below the shared 60-second limit. Setup and connection establishment are
recorded separately. No synthetic shader or benchmark matrix was used.

These are shader-compiler measurements on one real request through server SSH
loopback. They establish no GPU-driver, game-loading or gameplay-FPS speedup.

## Mechanism

The shader has 2,808 guest instructions and unresolved computed branches. The
previous fallback made each instruction a separate possible switch entry, which
forced large register-merge networks. The candidate keeps every original PC
legal while sharing case headers across conservative straight regions. Full
entries execute the normal body, and interior entries execute their exact suffix.
Both paths rejoin before control, source targets, predicate writers, derivatives,
subgroup operations, shared barriers and memory-order boundaries.

The other emitter change shares repeated first-fault reporting and static-bank
constant-load guards. It retains exact descriptor snapshots, executed access
checks and original fault sites. Repeated span lookup sharing now also covers
graphics stages. The metadata hash below is identical across the measured outputs:

`6a529960d3429e031ab8db72d1d1aae4a944078f127d410c0bae4377298fa73f`

## Existing loading stalls

`driver-stalls.json` joins required NVN queue/ready events to driver-worker
completion records in the source game log. Its source hash, extraction rules and
one-based source lines make the calculation reproducible. It identifies 103
required graphics preparation jobs with 59,060 ms of reported worker time, all on
worker 0 and with maximum required pending count one. Fifteen jobs over one second
account for 39,454 ms. These are worker durations, not exclusively Vulkan API-call
durations or a measured amount of recoverable game time.

`remote-shader-jobs.json` records 69 completed live CPU requests and one pending
request. Peak observed concurrency is two. Summed request duration is 96,125 ms,
including overlap, so it must not be presented as a recoverable wall-time total.

Command lookahead now supplies independent future CPU and driver work while the
real cursor remains parked. It retains a bounded binding shadow and preview
cursor, admits up to eight retained CPU jobs and three independent driver jobs,
and leaves real resource admission at execution. It skips guest-UBO-derived image
specialisations. The 8 ms preview budget is checked between operations.

The Vulkan/NVN output change removes blend settings, write masks and logic
operations from native executable keys only when the complete dynamic-state
capability is enabled. Actual draw state remains exact. Both changes need the
local integrating owner's whole-game acceptance to establish eligibility, overlap,
pipeline reuse and the remaining loading cost.

## Frozen producers and builds

| Producer | Source revision | Compiler identity |
| --- | --- | --- |
| Baseline | `e02d429ef062392ee50f9b749c5b566f5e69205b` | `e4b206bb83185576ec576bb7c4c8a4adb32b159ab538d19ba2fc8c7c672e99c1` |
| Shared helpers | `8b5f6d0d65082357bcd3cf77cfd4a4bfa6bd20ee` | `f05cccd31f273b840baba55d5597131694affe88b2e42ff6ad0e31e5660e6e2d` |
| Final combined candidate | `cd31b1c9cdfd703ddc2b06ea046015ac4f91a87f` | `c2afff9b1b76bd1d1daab7d60b825f95590453b71f0409bb4d3bddf25e543b63` |

The final `host` and `prepare-shaders` release build passed on `igor-server` in
49.35 seconds including wrapper overhead, with a clean frozen source checkout.
The earlier integrated lookahead/output build also passed. All builds and Rust
formatting ran on the server, with the production 75% CPU envelope. Every touched
handwritten Rust source file remains below 500 physical lines.

## Reproduction and raw files

`tools/benchmark_captured_shader.py` runs the same bounded comparison from an
existing private captured source cache and two frozen producers. It copies only
the exact source closure, creates separate empty artifact caches, uses the
existing lease and memory-bounded worker, and fully validates returned artifacts.
`--reuse-pair` requires the same captured request and baseline producer and carries
forward the previous measured budget.

The two `*-compare-command.json` files retain the exact invocation arguments.
`captured-shader/` contains the original pair, its compiler/validation stderr and
static structure counts. `captured-regions/` contains the final candidate with
the reused baseline. Build logs and their result records identify frozen source
revisions. Binary inputs and outputs remain private on the server.
