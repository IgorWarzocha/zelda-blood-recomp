# Normal native execution and sampled CPU attribution

The assembled normal run at `63caa9f58` finished with runner exit 0 and automatic
GPU power policy. Its original input+77..107s FPS window delivered 59 intervals
in 29.329378588s: **2.011634846711 FPS**. This recovered from the earlier 1.7748
FPS normal owner run, but remains 10.62% below the 2.250741842 FPS PR305 reference.
The requested 60 FPS forest target remains unmet.

The CPU and causal recordings started later. Their figures describe the captured
path and cannot be substituted for the earlier normal player-time window.

## Complete displayed interval selection

Capture: `build/diagnostics/20261123T032409.905100Z-performance`.
The existing collector selected the first 22 complete displayed intervals,
107301242984920 through 107312547442534ns (11.304457614s). They contain 1,311 valid
ordered batches, no missing fields, no invalid batches and no selected display
issues or limits. The closed trace has 1,547,715 rows; 874,461 are in this window.
The footer reports 38 frames, zero dropped rows and zero missing GPU results.
Its collection-cap flag is not evidence of a lost selected interval. The last
retained row is 107321317818047ns, after the selected window.

`selected22.json` contains the bounded aggregate receipt and the original
collector's counter and byte semantics. No raw stack bytes or private GPU data
are copied into this report.

## Executed coverage, recording and retention

| Measure, 22 displayed intervals | Value |
|---|---:|
| Whole tapes newly recorded | 384 |
| Whole tape reuses | 5,146 |
| Whole tape replay share | 93.056% |
| Tape draws / eligible candidates | 39,164 / 53,543 |
| Original tape operations | 131,253 |
| Total ordered recording wall time | 1,152,097,105ns |
| Recording wall time per displayed interval | 52.368ms |
| Physical programmes | 13,119 |
| Actually submitted programme primaries | 23,133 |
| Issued programmes in the submit chain | 20,803 |
| Extra legacy region-chain primaries | 2,330 |
| Native idle expirations | 0 |
| Whole-tape LRU evictions | 679 |
| Early physical tape returns | 5,542 |

Recording wall time fell from 104.755ms/display in the previous mapped capture.
The different instrumentation modes prevent assigning that entire difference to
one source change. The 52.368ms normal causal figure still exceeds the 32.787ms
PR305 causal reference. Higher replay share alone is not performance acceptance.

The remaining whole-tape misses are 188 empty buckets, 165 fixed graphics
variants, 19 explicit copy operand variants and 12 busy identical candidates.
There are no expired pipeline, heap, view, rate or copy witnesses. Idle storage
peaks at 268,434,196 bytes under its existing 256MiB cap; shared fixed native
products account for 1,169,096 bytes at peak. None of these are current guest
input publication leases. Current Sources retain those independently through
physical completion.

| Batch class | Batches | Recording wall time | New tapes | Reused tapes |
|---|---:|---:|---:|---:|
| No whole tape | 917 | 153.612ms | 0 | 0 |
| New tapes only | 34 | 147.048ms | 44 | 0 |
| Replays only | 259 | 200.440ms | 0 | 2,766 |
| New and reused tapes | 101 | 650.997ms | 340 | 2,380 |

Batches containing a new tape account for 69.27% of recording wall time. Mixed
batches also contain 2,380 reuses and ordinary programmes, so this is a location
of remaining cost, not an isolated first-record timer.

## CPU evidence and its limits

The actual host was sampled at 199Hz CPU-clock for 20s with user libdw callchains
and a 16KiB stack copy. The original synchronization receipt places recording
between 107300865441977 and 107320874280926ns. There are 6,868 direct IP records and
6,868 stack headers; 3,860 direct samples lie in the selected 22-display window.

The callchains are incomplete: 2,465 selected records have no recovered frame,
692 have one and 399 have two. Inclusive symbol totals therefore cannot reliably
attribute this recording cost. The direct leafIP module totals remain usable:
2,418 host, 1,012 libc, 167 translated guest and 136 RADV samples, with smaller module
counts preserved in the aggregate. Inlining and generic allocator leaves still
limit source attribution.

The issue thread has 1,041 selected direct samples. Exactly 37 land in the old
shared generated-slot selection family: 18 in the all-slot `retain` scan for
legacy regions, 8 in whole-tape `Layout::lease`, 7 in its all-slot minimum search,
and 4 in the legacy-region minimum search. This is **3.55% of sampled issue-thread
CPU**, or 0.96% of all selected CPU samples. It is a demonstrated ordinary-path
bookkeeping cost, not evidence that it dominates the frame deficit.

That owner selected a pipeline-qualified slot by scanning every completed slot
in a layout and pruning every weak pipeline on every lease. The coordinated
source change in `e2ec7331` indexes slots under their original weak pipeline and
capacity owner, selects preferred native variants only there, and retires one
weak-owner bucket incrementally. It preserves physical exclusivity, native
preference ordering, pointer incarnation, the same 64MiB global idle cap and
destruction outside the pool lock. Real combined build/game validation belongs
to the integrating owner; this report makes no measured speedup claim for it.

The preparation thread also samples material footprint measurement heavily.
Its source owner proved that `Material::measure` is already gated by the causal
`nvn_stage_preparation` event and a one-second diagnostic throttle. Those samples
expose late capture perturbation; they do not explain the earlier uninstrumented
FPS regression. The material owner handles that diagnostic work separately.

Current direct evidence does not isolate all remaining 52.368ms of recording
wall time or establish RADV DGC preprocess time. In particular, a sampled
hardware compute bucket is not automatically DGC preprocessing: earlier exact
code-object evidence matched such buckets to translated task shaders.
