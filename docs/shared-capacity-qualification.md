# Shared capacity qualification

Keep the independently qualified texture path. The original wide command policy
regressed when a raised publication ceiling disabled dormant reclamation.
The [repaired wide gate](#repaired-reclamation) preserves the larger transport
limits and restored the original control's displayed rate.

## Executed pair

The shared host `c86efdad` includes texture `7ad6dc43`, the command capacity
pilot and the shader capacity pilot. Rust and Cargo 1.100.0 built the release
host in 49.86 seconds at 12 jobs. Both legs loaded the same host
`e333a120d16a87ea978725afe888dc652c1d990d33eec3ad7eb79a7c479dbefc`,
the same ordered Rust-native guest `8930b617` and the same shader compiler
`88835d3c`. Both loaded 24 MiB of actual guest huge RX through the eligible
normal route. Both used the warm profile, private Gamescope and FSR Quality.

Control `20261124T110351.564047Z-performance` and wide
`20261124T110855.095594Z-performance` reached the same Kokiri Forest trail
with Link facing the nearby NPC. The respective run-local `window-83.png`
captures show both characters, foliage, the terrain and the existing fairy
shapes. The first wide launch `110643` stayed on Load confirmation after
three A requests. It was excluded. The wide retry used four A requests to
reach the same scene, without rebuilding or rerunning the control. Matching
begins at the first fault-checked displayed boundary after the trace trigger,
not at the first input request.

The host and compositor exited with code 0 on both legs, with no escalation,
swap or memory-limit events. Exact run files and the paired collector output
remain in the `vertex-broadcast` worktree.

## Command capacity

| Measure across 29 consecutive displayed intervals | Control | Wide |
| --- | ---: | ---: |
| Display rate in the traced interval | 2.102 FPS | 1.845 FPS |
| Median gap | 478 ms | 517 ms |
| Launch-window entries recorded | 77,338 | 78,299 |
| Accepted chains observed to reach their graphics timeline | 2,255 | 2,227 |
| Ready-limit cuts | 141 | 54 |
| Source seals at the operations limit | 647 | 272 |
| Peak pending launches | 128 | 168 |
| Peak outstanding recorder jobs | 8 | 16 |
| Peak fusion members | 32 | 64 |
| Launch-window capacity waits | 17 | 0 |
| Total full-window recorder join time | 16.43 ms | 11.19 ms |
| Total ordered recorder join time | 196 ms | 283 ms |
| Summed recorder service envelopes | 2.079 s | 3.425 s |
| Recorded tapes | 1,344 | 2,117 |
| Generated draws | 56,892 | 56,947 |
| Lifetime peak shared preparation credits observed by this cut | 128 | 250 |

The control trace dropped 3,624 rows. The wide trace dropped none, and both
reported zero missing GPU results. Captured event counts are lower bounds
where the trace lost rows. Recorder service envelopes can overlap and are
not CPU time. The timing and visible output qualify this warm, instrumented
workload only. Shader and command profiles changed together, so the FPS
result belongs to the batch. The kept texture path was active on both legs.

There were no observed full shared-credit admissions in either sampled
window. The 2,048 to 4,096 alternative was applied but neither leg approached
the old ceiling. Other host limits were exercised. The higher issue limit
reached 1,025 programs at a prefix boundary, up from 513. The capacity-only
launch waits removed 1.68 ms of summed waiting and the full recorder window
removed 5.25 ms of blocking join time. Those are small beside the increased
total join and recording envelopes.

## Publication retention

| Sampled publication owner | Control | Wide |
| --- | ---: | ---: |
| Peak retained charge | 268.43 MB | 433.58 MB |
| Peak tracked physical bytes still live | 51.54 MB | 83.23 MB |
| Fresh allocations between sampled endpoints | 845 | 8,288 |
| Busy retirement probes | 72,851 | 169,941 |
| Dormant nominations refused | 0 | 51,410 |
| Dormant inputs reclaimed | 16,950 | 0 |
| Publications | 320,512 | 322,560 |

The raised byte cap avoided nine budget declines but stopped triggering
the byte-pressure route that reclaims dormant products. The separate weak
nomination index held all 16,384 credits throughout the wide interval and
refused every sampled nomination. The cap at this owner is a distinct pressure
boundary. Address its reclaim or stale-entry progress directly before trying a
larger byte cap again. Simply raising the byte cap did not make the old live
products reusable.

Game process RSS at the manual capture was 11,151,120 and 11,150,008 KiB.
The main GPU client's resident VRAM was 14,008,532 and 13,916,444 KiB. These
are point samples and do not measure memory activity. The control cgroup
also held the release build, so cgroup peak does not isolate a gameplay RAM
delta.

## Shader preparation

The source pilot completed the same 841 original flights and reduced
`Prepared::decode` calls from 1,355 to 1,327. Actual suspensions fell from
55 to 52 and summed suspension wall time fell from 959.8 to 790.0 ms over
the runs. The source cache peak rose from 29.98 to 57.57 MB and optional
bind-worker completions rose from 903 to 1,100. This supports reduced
decode work and waiting, not a net CPU or FPS claim. Neither run opened
the live driver pool, so the four to eight lane change remains unqualified.

Use `python3 tools/diagnostics/command_capacity.py CONTROL_TRACE WIDE_TRACE`
for the matched command receipt and `tools/diagnostics/frame_causal.py
TRACE --publications --display-intervals 29` for the detailed publication
counter endpoints.

## Repaired reclamation

The first repair serviced weak-index pressure at publication reuse misses, made
newly returned exclusive slots eligible before busy slots of the same size and
bounded each eviction cohort. Its Forest gate `111900` restored the original
display rate but reached only 32 index sweeps, with 40,765 refusals and 7,929
allocations. That was not enough to repair reuse.

The deciding gate `20261124T112323.293178Z-performance` separates the reuse
target from the hard admission ceiling. A reuse miss can request a bounded
sweep at the reuse target or for index pressure. Reclamation does not need to
wait for byte admission to fail. The higher ceiling leaves room for overlapping
leases. Dormant callbacks cannot revoke active spans. The recycler still checks
actual last-owner exclusivity before any overwrite.

| Measure at the same 29 displayed intervals or sampled endpoints | Original control | Broken wide | Repaired wide |
| --- | ---: | ---: | ---: |
| Display rate | 2.102 FPS | 1.845 FPS | 2.101 FPS |
| Median gap | 478 ms | 517 ms | 471 ms |
| Launch-window entries recorded | 77,338 | 78,299 | 76,486 |
| Accepted chains observed complete | 2,255 | 2,227 | 2,133 |
| Issued program commands | 27,394 | 27,199 | 24,926 |
| Ready-limit cuts | 141 | 54 | 58 |
| Full-window recorder join time | 16.43 ms | 11.19 ms | 0 ms |
| Total ordered recorder join time | 196 ms | 283 ms | 261 ms |
| Fresh publication allocations | 845 | 8,288 | 1,234 |
| Initialized publication bytes | 3.25 MB | 9.23 MB | 0.69 MB |
| Busy retirement probes | 72,851 | 169,941 | 26,566 |
| Peak tracked physical publication bytes | 51.54 MB | 83.23 MB | 54.46 MB |
| Dormant nomination refusals | 0 | 51,410 | 0 |

The repaired run kept the larger transport widths and actually exceeded the
former bounds: peak wavefront 241 launches, 13 outstanding recordings,
64 fusion members and 1,025 ready programs at a prefix cut. It issued fewer
program commands while recording comparable launch and query work. It also
completed 1,161 reuse sweeps, reclaimed 12,479 dormant owners and found
489 exact-size exclusive slots on retry. The weak index peaked at 15,100
instead of staying pinned at 16,384. The shared worker credit peak was 270,
below even the original ceiling. Do not attribute a benefit to that increase.

The repaired source was `39845a51`. Cargo and Rust 1.100.0 built the exact
release host `0151f0d14e26fe9244835c25290ca57a4809eea830934dda04c1b21a05762e0a`
in 44.81 seconds with unchanged inputs. The retained texture path and production
shader source policy were active, with the unqualified driver pilot removed.
The guest, 24 MiB hot RX, compiler identity, display and FSR settings matched
the earlier pair. The run-local `window-84.png` shows Link facing the same NPC
with the Talk prompt. Host and compositor exited 0, with no swap, escalation
or memory-limit events. The 33-display trace dropped no rows or GPU results.
This qualifies the assembled route. It does not establish an isolated FPS gain,
60 FPS gameplay, or the cold driver ceiling.
