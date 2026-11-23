# Fixed native owner retention, 22 completed displayed intervals

Source 80302a8c retains actual native image views and rate-conversion products across temporary invocation wrappers. The selected mapped capture admits 5,113 existing tapes and 637 new tapes, an 88.92% admission replay share. All measured fixed-operand expiration classes are zero. The preceding normal capture had 4,569 expirations and 13.89% replay.

This establishes reuse of native structure. It does not establish performance acceptance. Ordered preparation and recording still cost 104.755 ms per displayed interval in the mapped capture, above the pre-tape PR305 normal baseline of 32.7873 ms. A normal FPS result for 80302a8c was not available when this receipt was written.

[comparison.json](comparison.json) contains the exact selected counters, original capture boundaries, existing span summaries and source accounting qualifications. No new workload or profiling was performed to produce this receipt.

## Comparable boundaries and separate cohorts

Every column uses the first 22 consecutive completed guest-display intervals from the original collector. The RGP captures remain distinct from normal execution. Their selected trace durations are not normal FPS measurements.

| Metric | Prior mapped 802dd136 | Latest normal e76efab8 | Fixed-owner mapped 80302a8c |
| --- | ---: | ---: | ---: |
| Capture |20261123T014011.939258Z |20261123T021154.317943Z |20261123T024016.552255Z |
| Selected trace duration, s |13.8814 |12.2525 |14.3555 |
| Valid ordered batches |1,278 |1,310 |1,330 |
| New tapes |6,078 |4,756 |637 |
| Reused tapes |183 |767 |5,113 |
| Tape admission replay share |2.92% |13.89% |88.92% |
| Draw candidates |54,822 |53,875 |54,439 |
| Draws in whole tapes |39,962 |39,427 |39,874 |
| Draws in all generated routes |45,277 |44,836 |45,401 |
| Ordered logical programmes |71,096 |69,403 |70,437 |
| Ordered physical programmes |14,812 |13,084 |13,657 |
| Ordered preparation/recording wall, total ms |3,165.416 |2,728.507 |2,304.607 |
| Same wall, ms/display |143.883 |124.023 |104.755 |
| Accepted issued programmes |24,921 |20,938 |23,562 |
| Actual accepted primary commands |27,243 |23,298 |25,944 |
| Extra primaries from fallback chains |2,322 |2,360 |2,382 |
| Primaries containing generated execution |7,422 |6,703 |6,941 |

Whole tapes cover 73.25% of current draw candidates. All generated routes cover 83.40%. Each whole tape is one primary even when it contains many generated executions. The 41,065 generated execution actions in the current capture must not be reported as41,065 primary command buffers.

Accepted issued programmes include image initialization, selected window cuts and semantic query-ledger reductions. They therefore exceed the ordered-batch physical programme count. Command-chain counters exclude endpoint probes and enqueue fault/epoch auxiliaries. The 2,382 extra primaries are 1,191 remaining legacy island chains with a fresh prefix and suffix. Whole tapes do not add those two boundaries.

The latest normal cohort measured 52 displayed intervals in 29.298622747 s in its separate input +77..107 s acceptance window, or 1.77482745 FPS. The preceding PR305 normal result was 2.250741842 FPS. Neither result measures the new 80302a8c combination.

## The selected prefixes precede capture loss

The latest mapped full trace reaches the 2,000,000-event cap and later reports 584,778 dropped events. The selected endpoint is 104863350287757 ns. There are 954,096 retained event rows at or before that endpoint and 1,045,904 after it. The last retained event is 104880879275690 ns, 17.529 s after the selected endpoint. GPU result loss is zero.

The original recorder in `platform/src/frame_trace.rs::send` increments the record count before admitting a line. Over-cap events are dropped before timestamp formatting and channel admission. Exactly 2,000,000 emitted data rows rules out channel loss below the cap. The selected first 22 intervals lie inside that retained prefix. The complete 40 s capture must still be described as truncated.

The prior mapped trace likewise emitted exactly 2,000,000 rows. Its selected endpoint had 942,224 rows before it and 1,057,776 after it. Its full-run footer reports 812,355 later drops. The latest normal trace emitted 1,432,346 rows with zero drops and zero missing GPU results. All three selected windows have zero invalid batch rows.

## Remaining recording cost

[OrderedBatch::flush](../../../nvn/src/program/fusion.rs) starts `record_wall_ns` immediately around `Compiled::build_streams`. Current Sources, replacement Launches and alias/material selections already exist at this point. Source detach/seal, StagePacket construction and upstream host context preparation are outside this counter. Later issue-Ledger helper construction and queue submission are also outside it.

The current closed trace separates batches as follows. A batch can contain ordinary fresh programmes in addition to its admitted tapes.

| Batch contents | Batches | New tapes | Reused tapes | Tape draws | Wall, ms | Share of recording wall |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| No admitted tapes |927 |0 |0 |0 |158.378 |6.87% |
| New tapes only |47 |77 |0 |1,583 |280.989 |12.19% |
| Reused tapes only |206 |0 |1,745 |9,638 |187.293 |8.13% |
| Both new and reused tapes |150 |560 |3,368 |28,653 |1,677.947 |72.81% |

Batches with at least one new tape account for 85.00% of recording wall. The replay-only batches include 2,105 newly prepared physical programmes: 1,745 retained tapes and 360 ordinary programmes. Their 187.293 ms is consequently an upper bound for the replay work in those batches, not an isolated cache-hit timing.

One representative expensive batch, 128246, records 9 new tapes containing 332 draws and no replays. Its recording wall is 119.355 ms. Eight admissions have no retained structural candidate and one differs in graphics state. Another mixed batch, 125009, records 8 tapes, reuses 4 and costs 101.140 ms across 470 tape draws. These real batches show that the remaining misses can contain substantial draw runs. An 88.92% hit rate by tape count does not establish 88.92% replay by draw count. Current mixed-batch counters only bound replayed tape draws between 13,006 and 37,731 of 39,874.

### What a replay still performs

`Cache::prepare` calls `Input::new` before cache lookup. This builds current entry and operation-shape vectors, scans buffer/image effects and report overlaps, packs every generated draw record, and computes the structural hash. Matching checks the retained fixed graphics state and query owners. Replay then compares and writes changed records and tables, clones private query/timestamp ownership and reconstructs the current `Recorded` product. It does not emit Vulkan commands, allocate new query slots or reconstruct output command tables.

A first recording additionally leases a generated stream and scratch range for every draw, creates a command pool and primary, allocates predicate/report tables and query leases, reconstructs barriers/rendering/query outputs and emits each native command. `nvn/src/program/tapes/record.rs` uses existing timestamp and sample engines. It does not compile a new report/reduction utility pipeline per tape.

There is no existing inner timing interval for Input construction, hashing/matching, changed-byte publication, query-table construction or Vulkan recording. The trace cannot defensibly assign the 2.305 s total to any one of those operations. The evidence supports concentrating on remaining first-record paths before attributing the regression to replay token packing.

Existing `nvn_allocate_memory` events sum to 3.670 ms of CPU time and 3.722 ms of wall time for 33 calls across the selected window. Only 9 calls come from generated storage, totaling 0.259 ms CPU and 0.253 ms wall. These events measure native device-memory allocation, not each suballocation, VkBuffer creation, command-pool creation or command emission. Native heap allocation itself cannot explain the 2.305 s recording total.

The existing outer inclusive spans are 8.174 s for `nvn_issue`, 3.977 s for `nvn_issue_aliases` and 7.432 s for `nvn_submit_realize`. Parallel preparation jobs sum to 42.075 s across worker threads. These intervals overlap and must not be added. None provides a finer child timer inside native tape preparation. The hardware capture analysis also did not isolate a valid per-execute DGC preprocessing cost. Unattributed hardware shader events must not be relabeled as preprocessing.

## Changed input publication

These exact path counters cover the first linked use of each encoding. Input bytes are the complete record/count/table payload considered. Written bytes are actual host publications. They are neither GPU traffic nor retained working-set size.

| Path | Input bytes | Host-written bytes |
| --- | ---: | ---: |
| First recording |3,195,656 |3,182,224 |
| Replay |9,200,512 |4,731,724 |
| Total |12,396,168 |7,913,948 |

Replay leaves 4,468,788 bytes unchanged. The current source still repacks and compares those bytes. The capture does not expose a time for that comparison alone.

## Retained working set and admission

| Current selected counter | Value |
| --- | ---: |
| Idle budget |268,435,456 bytes |
| Peak charged idle bytes |268,434,208 |
| Peak separately charged shared fixed owners |1,323,648 bytes |
| Peak live templates, active and idle |6,204 |
| Largest individual template charge |403,872 bytes |
| LRU evictions |1,398 |
| Completed physical returns |5,761 |
| All returned templates |5,761 |
| Oversize/unretained returns |0 |
| Expired templates |0 |
| Pipeline/heap/view/rate/copy expiration classes |0 each |
| No retained structural candidate |311 |
| Different graphics state |281 |
| Different explicit copy operand |16 |
| Identical template still owned by an invocation |29 |
| Other mismatch classes |0 |

Return and eviction counters are deltas delivered at the next eligible admission, so individual returns can cross a displayed-window boundary. Zero expiry means the native view/pass split removed the measured ephemeral-wrapper failure. It does not mean every new template should have matched an old one. No-candidate misses can represent changed structure, a new pipeline, or an evicted prior variant. A graphics-state mismatch preserves the original fixed-state proof.

The cache now reaches its unchanged 256 MiB idle charge cap. The trace establishes pressure and LRU eviction. It does not contain a reuse-distance distribution or a counter tying each of the 311 empty misses to a particular eviction. Raising the cap would not be justified by these counters alone.

### What the byte charge includes

The current budget formula in [tape recording](../../../nvn/src/program/tapes/record.rs), [generated storage leases](../../../nvn/src/generated/layout.rs) and [table storage](../../../nvn/src/program/tapes/data.rs) is source accounting rather than a measurement of committed VRAM.

| Retained component | Current charge |
| --- | --- |
| Native command pool/primary |16 KiB reserve per tape |
| Private predicate word storage |Requested storage bytes, at least 16 |
| Generated argument stream and CPU previous-record shadow |Twice the requested stream bytes |
| Generated preprocessing |Queried scratch requirement size per recorded execution |
| Report/predicate tables |Requested GPU bytes plus capacities of words, current bytes and previous bytes vectors |
| Sample query leases |64 bytes per retained slot |
| Shared fixed views/rate passes |Deduplicated physical owner charges, including 4 KiB native-view reserves, descriptor metadata and actual private rate-image allocation requirements |

The capture has no separate argument/preprocess/native/query component gauges. Timestamp/query backing pools, allocation alignment, opaque driver object storage and some host metadata are not independently represented by this charge. Consequently a numerical split beyond the separately exposed 1,323,648 fixed bytes would be invented. The idle charge also excludes currently active tape leases.

## Dynamic input ownership remains outside idle tapes

The idle `Template` contains no Source, Launch, StagePacket, current Material, Surface or dynamic root/constant/window Span. The [template](../../../nvn/src/program/tapes.rs), [dynamic record storage](../../../nvn/src/generated/run.rs) and [table patches](../../../nvn/src/program/tapes/data.rs) make this boundary explicit. Generated streams and their previous-record shadows hold encoded BDA numbers, not ownership of the addressed Buffer. Report tables retain scalar destinations and patch positions. Explicit native Copy/Fill operands retain weak Buffer witnesses. Native views retain weak original-image witnesses. The retained rate pass owns its private physical output and native source view.

The fixed resident descriptor heap and schema have an independent strong owner: `Template.runs` → `Run._pipeline` → `Installed.heap` → `HeapPlan.vk` → `Plan.resident`. Dropping obsolete DescriptorMaterials therefore does not destroy the heap needed by a retained tape. Current material arrays and their root addresses remain changing invocation operands.

Current Compiled Sources and replacement Launches continue to own current resource admissions through physical completion. The early-retirement path returns an exclusively owned completed tape before reclaiming those heavy current Sources. All 5,761 observed returns use that path.

This source ownership separation rules out direct idle-tape retention of the private stage publication Buffers. It does not rule out temporary retention by current Sources, the asynchronous reclaimer or host procedure/publication owners. The independently observed dormant-control-book publication pressure belongs to that current host ownership path. It must not be explained by the tape cache holding raw BDA values.

## Reproduction

Run the existing report for each listed capture on the desktop checkout:

```bash
python3 tools/diagnostics/frame_causal.py build/diagnostics/20261123T024016.552255Z-performance/frame-causal.tsv --generated-regions --display-intervals 22
```

The saved JSON retains the exact selected boundaries and includes the bounded aggregation of existing ordered-batch and span events. No raw trace or game input is included in this receipt.
