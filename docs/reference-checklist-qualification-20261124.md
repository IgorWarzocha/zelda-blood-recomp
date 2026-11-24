# Shader and recorder qualification, 24 November 2026

PRs #319, #323, #324 and #326 passed the shared original Forest gate at source
`5fe3ec9ab0b78031792601ad1e2dc80ebc940ae0`. The frozen Rust/Cargo 1.100.0
release build took 46.803 seconds; tracked source stayed unchanged.
The [bounded receipt](../build/diagnostics/20261124-shader-owner-qualification/qualification.json)
records the host, native product, compiler and original screenshot hashes.
Raw game inputs, screenshots, traces and CPU profiles remain private.

## Original workload result

The host compiled and installed all 248 selected compute variants, with no
cache hits or failed variants. This includes the variants that failed before
the original FFMA.RZ implementation was corrected. Native exact FMA support
was enabled for F16 and F32. Compiler acceptance does not prove execution of
every rounding or fault branch.

Graphics preparation created 6,821 distinct PSOs: 1,120 resident and 5,701
driver-prepared products. No missing current stages, creation errors or
pressure deferrals were recorded. All 1,885 artifact jobs returned.

The game first presented at 706.831 seconds and continued through frame 3,307
at 856.494 seconds. Root inspected the retained final image, `window-852.png`:
Kokiri Forest, Link, the NPC, the Talk prompt, terrain, foliage and HUD were
recognisable. Existing white fairy shapes remain. This is a scene observation,
not a complete visual-correctness verdict.

The exact original host received SIGTERM and exited with status 0. The
compositor also exited 0, the child wait receipt was present, and no escalation
occurred. Shutdown took 3.355 seconds. The owned resource slice was subsequently
inactive and empty. Its peak memory was 18,377,883,648 bytes, with no high-limit,
maximum-limit or OOM events and no swap use.

## Reached sampler and recorder work

The whole trace completed its 16-second collection with 33 guest completions,
zero dropped records and zero missing GPU results. The preceding capture
boundary is excluded from that count. Counter intervals are their actual first
and last snapshots, rather than the entire game run.

| Recorded work | Count | Snapshot interval |
| --- | ---: | ---: |
| Sampler captures | 6,079 | 15.733 s |
| Opaque sampler uses | 32,794 | 15.733 s |
| Successful decoded numeric variants | 47,849 | 15.733 s |
| Complete sampler union products | 68 | 15.733 s |
| View-class products | 68 | 15.733 s |
| View rows visited / retained classes | 9,316 / 272 | 15.733 s |
| Native sampler/view checks | 37,876 | 15.733 s |
| Recorder clear launches | 2,527 | 15.678 s |
| Recorder dispatch launches | 6,694 | 15.678 s |
| Recorder draw launches | 28,094 | 15.678 s |

The 24.002-second CPU recording contains 10,164 samples and no recorded lost
events. No sampled stack names the removed
`descriptors::sampler_uses::Requirement` type. This bounded observation
supports the reached source transformation; sample incidence is not a call
count, exclusive CPU time or proof of absence outside the recording.

Exact known sampler pairs have zero positive counter coverage here. Launch
class counters do not prove every supported callback or the guarded
ClearColor operand route. Their source admission and first-fault reviews
remain separate evidence.

## Performance boundary and next work

The earlier `011011` cold run also created 6,821 graphics PSOs. Its graphics
phase took 376.260 seconds; this combined batch took 525.338 seconds. The
584 additional inventory entries were duplicate recipes. The shared gate
therefore establishes successful execution and completion, not faster startup
or an isolated FPS improvement.

The bounded original Mesh replay in [shader preparation outlining](shader-preparation-outlining.md)
still establishes its own reduction in generated blocks, optimiser time and
peak RSS. It does not explain the total cold-graphics difference. Dynamic
raster parameters, residual compiler jobs and frame-path pipeline waits remain
follow-up work. Broader sampler limits, recorder ownership, precise
invalidation, foliage correctness and the whole-game 60 FPS goal stay open.
