# Ordered command capacity

The host limits separate the mixed launch window, sealed source size, physical
fusion groups, outstanding recording jobs, ready issue prefixes and optional
shader-data publications. They do not express NVN command or control memory
limits. A full host recording queue consumes the oldest recording result. Ready
results are consumed in order at any occupancy. The queue issuer flushes at
the existing dependency cuts even when the batch is small.

The integrated route uses the wider transport bounds together with the repaired
publication reuse target. Speculative preparation keeps its own adaptive budget
and required-producer progress route.
The `control` and `wide` switch belongs only to the archived
[qualification revisions](shared-capacity-qualification.md).

| Host bound | Control | Wide |
| --- | ---: | ---: |
| Captured launches and pending entries | 128, 512 | 256, 1024 |
| Operations per sealed source | 128 | 256 |
| Fusion fragments and operations | 32, 128 | 64, 256 |
| Pending ordered encodings | 8 | 16 |
| Ready programs and prefix owners plus reservation ends | 512, 1024 | 1024, 2048 |
| Shared preparation credits (archived pilot only) | 2048 | 4096 |
| Optional shader-data retention charge | 256 MiB | 512 MiB |

The issue limit is tested at the existing prefix boundary, so a completed
prefix can cross it. A standalone source can also exceed the fusion limit.
The prepared metadata fallback retries admission only at the original
consumer head and runs there if it still has no credit. Detached logical
source seals retain their existing producer lifecycle. Vulkan command-pool
leases, query limits, physical submission retirement, tape eviction and
texture bank limits do not change. The shader-data owner still reclaims
optional storage under the original local-heap reserve.

Read `nvn_command_window` for capacity waits, occupancy and source seals.
`nvn_link_recording` distinguishes full-window claims from blocking joins and
reports group cut reasons. Its byte peak is the estimated concurrent recording
input allocation owned by outstanding entries. It excludes shared sources
and resources, and some previously admitted inputs can already be encoded.
`nvn_recording_credit_budget` and `nvn_recording_queue_capacity` describe
the integrated adaptive speculative budget and its queue. The archived pilot's
`nvn_preparation_capacity` is not a second credit owner. Upload initialization
debt is neither transfer traffic nor heap allocation. Compare
`nvn_data_publication` retained charge and physical live bytes separately,
and use the runner's actual process and device memory receipts for footprint.
Normal present progress and completed GPU receipts determine throughput.
Compare the paired captures on their common initial successful-display
intervals with `python3 tools/diagnostics/command_capacity.py CONTROL_TRACE WIDE_TRACE`.
Row counts are lower bounds when the trace reports loss. Cumulative counter
deltas cover their sampled timestamps, not the whole display interval.
