# Native execution after slot ownership and private C0 qualification

The normal game at `61bd1e73f20c768181c8782ecd784d44557a8eeb` completed with runner
exit 0, no fault marker and automatic GPU power policy. This report describes
its later CPU and causal recording, not the preceding normal FPS window. The
integrating owner records ordinary displayed throughput separately; these
results do not establish an overall performance acceptance.

The capture is `build/diagnostics/20261123T042013.850936Z-performance`. The original
collector selects the first 22 complete guest display intervals, from
110489734928579 through 110501206126077ns: 11.471197498 seconds. All 1,304 ordered
batches have the expected fields. The full trace contains 1,570,270 rows, of which
878,736 lie in this interval. Its footer reports 38 frames, zero dropped rows and
zero missing GPU results. The last retained row is 110510039148733ns, after this
window. The collection-cap flag does not indicate a missing selected interval.

`selected22.json` retains the existing collector's exact counter/byte semantics,
selected batch costs and bounded CPU leaf facts. `spans22.json` adds scope unions
from matched `span_begin`/`span_end` IDs in the same original clock domain. Raw
stack bytes, guest data and private GPU captures stay in the run directory.

## Native work and the remaining recording cost

| Measure over 22 complete displays | Previous normal 032409 | Current normal 042013 |
|---|---:|---:|
| New whole tapes | 384 | 370 |
| Whole-tape reuses | 5,146 | 5,033 |
| Replay share by tape count | 93.056% | 93.152% |
| Tape draws / generated candidates | 39,164 / 53,543 | 39,406 / 53,979 |
| Ordered recording wall time per display | 52.368ms | 48.461ms |
| Physical programmes | 13,119 | 12,847 |
| Actually submitted programme primaries | 23,133 | 23,054 |
| Issued programmes in the submit chain | 20,803 | 20,688 |
| Extra legacy-chain primaries | 2,330 | 2,366 |
| Whole-tape LRU evictions | 679 | 690 |
| Early physical returns | 5,542 | 5,404 |
| Expired fixed operands | 0 | 0 |

The current recording total is 1,066,148,907ns. It remains above the PR305 causal
reference of 32.787ms/display. Native reuse and the pool improvement are measured
work reductions; they have not recovered overall normal frame delivery.

The submit-domain primary counters include image initialization, selected window
cuts and semantic query-ledger reductions. They are not a one-to-one generated
action count. Current submit totals are 8,355 accepted submits, 19,898 original
programmes, 20,688 issued programmes and 23,054 programme primary commands. Of
those primaries, 6,586 contain generated execution; probe markers contribute zero.

| Batch class | Batches | Recording time | New tapes | Reuses | Tape draws |
|---|---:|---:|---:|---:|---:|
| No whole tape | 918 | 156.555ms | 0 | 0 | 0 |
| New tapes only | 30 | 97.624ms | 35 | 0 | 1,157 |
| Replays only | 256 | 220.084ms | 0 | 3,093 | 19,709 |
| New and reused tapes | 100 | 591.886ms | 335 | 1,940 | 18,540 |

Batches containing a new tape account for 64.67% of recording time. Mixed batches
also contain reused and ordinary programmes, so that figure is not an isolated
first-record timer. Count-weighted replay particularly hides shape differences:
new-only batches average 33.1 tape draws per new tape, while replay-only batches
average 6.37 draws per reuse. A count-only hit rate is not a cost-weighted result.

The 370 misses comprise 174 empty buckets, 172 fixed graphics variants, 21 fixed
copy operands and 3 busy identical candidates. There are no expired pipeline,
heap, view, rate or copy witnesses and no rejected oversized retention. Idle
storage peaks at 268,433,996 bytes under the existing 256MiB cap, with a largest
individual tape of 293,040 bytes and shared fixed native products peaking at
1,066,296 bytes. The observed 690 evictions establish pressure. They do not show
which empty requests were compulsory first uses or repeats of evicted exact
structures, so they do not by themselves justify increasing the budget.

Reason-weighted batch costs overlap: batches with an empty miss account for
510.816ms; graphics variants 478.949ms; copy variants 18.892ms; busy candidates
10.141ms. These must not be added. They locate costly groups but cannot assign a
specific amount to one failed lookup or native object allocation.

Current exact host publications are 2,106,532 written bytes on first recording
and 5,154,188 changed bytes on replay. Replay compares 10,118,944 input bytes.
These are host input publications, not measured GPU traffic or preprocess cost.

## CPU and scope evidence

The selected interval has 3,867 direct CPU samples out of 7,052 in the whole
199Hz CPU-clock recording. There are equally many stack headers, but 2,428
selected stacks have no recovered frame and 710 have one. Inclusive callchain
attribution is therefore not reliable. This capture uses `cpu-clock:u`: it does
not measure kernel execution, even though kernel work can contribute to wall
latency. Direct leaves, thread identities and module counts remain separately
usable, with inlining and unresolved symbols as explicit limits.

The issue thread has 1,016 selected samples. The old generated-slot scan family
fell from 37/1,041 to 1/1,016 issue-thread leaves: 3.55% to 0.10%. The sole current
sample is in the new owner-local pool lookup. There are no sampled old global
retain/minimum walks. This verifies the ordinary source work removed by
`e2ec7331`; it does not establish a whole-frame gain.

The issue thread's named leaves now disperse across original alias/material and
interval ownership: material lookup, ImagePage/OwnerPlane range searches,
coherence capture, predicate admission and committing current operations. There
are 18 explicit tape helper leaves, including six `Input::new`, four input-table
updates and four fixed-identity liveness checks. This is a lower bound because
native driver, allocator and inlined work can appear elsewhere. It is not enough
to attribute all remaining recording time to metadata preparation.

| Existing scope | Union over this window | Boundary and overlap |
|---|---:|---|
| Preparation `nvn_submit_realize` | 5,427.602ms | 132 preparation-owner scopes |
| Preparation detached body | 5,396.252ms | Inside submit realization |
| Parallel preparation jobs | 2,997.359ms | Summed across worker threads; not a critical-path duration |
| Alias work | 2,248.533ms | Includes the link scopes below |
| Conditional admission | 1,979.385ms | Contains nested current-input/alias work |
| Physical linking | 1,357.555ms | Contains the 1,066.149ms ordered native build total |
| Current-program preparation | 1,252.793ms | Includes nested projections and alias work |
| Current-operation commit | 643.356ms | Semantic publication/admission, not recording alone |
| Conditional acceptance | 568.984ms | Contains nested alias work |
| Queued-word projection | 254.796ms | Nested within the issue/preparation scopes |

Each row is unioned within its own scope label and thread before accumulation.
The rows overlap and must not be summed into a frame or critical path. Alias
scopes contain 426 issue-thread direct samples, 173 unresolved. The existing
`Compiled::build_streams` timer accumulates separate elapsed regions and is only
published later in the ordered-batch receipt; subtracting it from receipt time
would invent a contiguous interval. There is no existing first-record subphase
timer that separates driver allocation, command serialization and input filling.

The preparation thread has 858 selected samples. Material footprint measurement
is capture-only work behind `nvn_stage_preparation` and its diagnostic throttle;
it does not explain the earlier uninstrumented FPS result. The independent
publication/preparation receipt in `a628430a` confirms these scope totals and
preserves its own source and control ownership findings.

The next ordinary CPU measurement must therefore leave causal instrumentation
unconfigured, retain actual host/ELF/input provenance and sample kernel as well
as user CPU where authorized. An untriggered causal configuration is insufficient
for that distinction: `frame_trace::configured()` still retains owner history
and enables some preparation bookkeeping before event collection starts.
