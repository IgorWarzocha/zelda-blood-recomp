# Exact guarded-page queries

Native CPU admission and write harvesting now borrow interval projections from
their original locked owners. Boolean guard queries construct one tree range,
instead of finding a predecessor and then constructing an intersection range.
Read-only synchronous partitions and guard gaps stream directly to their
consumers. No observation or authority result survives its original scope.

## Captured workload

The original `20261124T032007.687842Z-performance` CPU capture contains 10,560
sample records over 24.0008 seconds from the frozen `450ac8bc` host. Concrete
caller chains identify the following overlapping stack incidences.

| Recorded method | Stack incidences |
| --- | ---: |
| `NativeWatch::harvest` | 119 |
| `GuardedPages::overlaps` | 114 |
| `CpuGuard::overlaps` | 108 |
| `CpuGuard::harvest_spans` | 53 |

These are samples, not invocation counts or exclusive time. Generic BTreeMap
symbol names also occur in `CpuSourceStamp::status` callers. Those source-stamp
queries are a separate owner and are unchanged. The earlier run's shutdown
failed; its positive sampled caller evidence remains usable. The same host later
passed the verified shutdown described in the [runner receipt](../build/diagnostics/20261124-runner-shutdown/README.md).

## Work removed at the existing owners

`GuardedPages` stores disjoint half-open runs. For a nonempty query, the last
run whose start is below the query end either overlaps, or its end is at or
before the query start. Every earlier run then ends no later, so one predecessor
lookup answers the original boolean question exactly. Empty queries remain false.
Generation assignment and removal still maintain the original runs.

The gap iterator walks the same clipped intersections and emits the same holes.
A final empty sentinel emits only the remaining tail. Arming still collects the
exact newly revoked pages before changing ownership. CPU copy preparation still
collects its exact protected intervals before changing PTE state. Their
intermediate gap vectors are removed.

The synchronous partition borrows the original sorted registration intervals.
It yields each asynchronous gap and synchronous intersection in the original
order, with exact clipped endpoints. Harvest classification builds only the
owned result needed after releasing the history lock. An entirely synchronous
observation bypasses guard lookup because it must retain all synchronous dirty
history even when GPU guards revoked those PTEs.

Other read-only consumers borrow the same partition: pre-write protection,
write accounting, watch re-arming, generation release and supported-range
qualification. Native stream admission asks only for the first partition and no
longer builds the remainder. Promotion keeps an owned partition because it
changes the registration intervals during traversal. `watch_spans` retains its
owned result because its caller uses that result after the history loan ends.

## Preserved boundaries

The original history lock protects every borrowed traversal. Exact generations,
permission checks, GPU guard removal, native fault order and queued-neighbour
limits remain at their existing owners. Synchronous dirty epochs are harvested
as before. Writable-PTE state remains separate from dirty history. Kernel scans,
write protection, revocation and resume operations are unchanged, including
partial-failure handling.

The implementation retains no cache, new generation shortcut or negative
admission result. It changes neither CPU source stamps nor publication receipts.
Root source review, Rust 1.100 formatting and the isolated `memory` check passed.
The check compiled both `memory` and `range_watch` from this worktree into a new
private target in 0.596 seconds, with unchanged source and both artifacts marked
`fresh: false`. The owned resource slice was inactive and empty afterward.
See the [bounded qualification](../build/diagnostics/20261124-guard-harvest/qualification.json).
The shared original Forest gate passed. Its CPU export contains 84 GuardedPages
overlap, 89 CpuGuard overlap, 104 NativeWatch harvest and 37 harvest_spans stack
incidences. Two original Forest images bracket that sample window. These are
overlapping sampled stacks, not calls or an isolated speedup. See the
[combined qualification](raster-window-guard-qualification-20261124.md).
No FPS gain is claimed.
