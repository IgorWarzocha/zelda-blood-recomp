# Stage publication and control ownership receipts

These are actual desktop forest captures. The selected work window is the first 22 completed display intervals in each capture. Counter families use their own nearest available snapshot endpoints; none of these three component/packet spans fully brackets the first display edge. Rates and deltas belong to the reported snapshot span, not an assumed exact frame boundary.

The runs are not an isolated A/B test: the first included cold native preparation, the second used RGP, and the third was a normal auto-policy run with later native and control-owner changes. The measurements establish exercised mechanisms and remaining ownership failures; they do not isolate an FPS gain from read-prefix narrowing.

| Receipt | First combined, cold | Mapped RGP diagnostic | Normal control handoff |
|---|---:|---:|---:|
| Run | 20261123T010600.366065Z | 20261123T014011.939258Z | 20261123T021154.317943Z |
| 22-display span, seconds | 18.303254048 | 13.881362291 | 12.252474035 |
| Component snapshot span, seconds | 18.108673215 | 13.775027736 | 12.150355819 |
| Whole-packet snapshot span, seconds | 18.269693697 | 13.797921051 | 12.283117350 |
| Component lends | 38017 | 56854 | 56995 |
| Changed component publications | 250880 | 233472 | 222208 |
| Component lend fraction | 13.159% | 19.583% | 20.413% |
| Explicit host writes W + I, bytes | 34316664 | 25404256 | 23675100 |
| Dedicated allocations | 0 | 0 | 0 |
| Unretained publications / budget declines | 0 / 0 | 0 / 0 | 0 / 0 |
| Dedicated physical live bytes at end | 46743296 | 44079360 | 45380864 |
| Conservative retained charge at end, bytes | 244504320 | 231234048 | 237905920 |
| Busy share of retirement inspections | 0.385% | 0.613% | 0.277% |
| Whole packet lends / builds | 10547 / 102091 | 17475 / 97216 | 17927 / 94718 |
| Whole packet lend fraction | 9.364% | 15.237% | 15.915% |

Full packet lends bypass component publication calls, so their populations must remain separate. W + I counts explicit host stores, including initialization; it is not measured PCIe traffic. The dedicated live-byte gauge excludes other NVN buffers. The retained charge is a conservative cache policy charge, not total VRAM. Retired slots include busy and reusable entries; busy inspection counts are not distinct stalled allocations.

## Exact counter endpoints

| Capture | Family | First snapshot ns | Last snapshot ns | Offset from first / last display edge ns |
|---|---|---:|---:|---:|
| First combined, cold | components | 99149394027824 | 99167502701039 | 344730348 / 150149515 |
| First combined, cold | packets | 99149263210283 | 99167532903980 | 213912807 / 180352456 |
| Mapped RGP diagnostic | components | 100996394155870 | 101010169183606 | 176925175 / 70590620 |
| Mapped RGP diagnostic | packets | 100996410990706 | 101010208911757 | 193760011 / 110318771 |
| Normal control handoff | components | 102734460954627 | 102746611310446 | 256782172 / 154663956 |
| Normal control handoff | packets | 102734353976382 | 102746637093732 | 149803927 / 180447242 |

The mapped trace eventually dropped 812,355 records and its full footer does not match the retained boundary rows. Its selected prefix was independently checked: frame 3622 followed by frames 3623 through 3644, each displayed and consecutive. Its publication snapshots have no missing/truncated fields or counter regression. The normal control trace has a complete 35-frame footer, zero dropped records and zero missing GPU results; its selected prefix is frames 3466 through 3488.

## What the original site fix changed

In the mapped capture, retained local procedures supplied 80,682 site lends, including 29,894 returns to a prior local variant and 49,456 lends across equivalent stage interfaces. There were zero local variant evictions. Whole-packet first failures still included 31,782 empty sites and 52,760 bank changes. That evidence led to tracing the next lifetime boundary rather than enlarging the publication budget.

The original stage cells were attached to an SDK recorder incarnation. Finalize releases that recorder even when its control-memory programme position is reused by a later temporary recorder. The original control-slot/List retirement boundary can nominate a compact procedure product without retaining the old List, Context, descriptor book or command authority.

## Exercised control handoff and corrected lifetime

The normal control snapshot span is 102734339710481 through 102746595079370 ns, lasting 12.255368889 seconds. It records 847 nominated products, 198 successful product handoffs, and 2,466 lent cells. There were 22 whole-list length misses, no operation-shape or device misses, and no nomination budget declines. The sampled pending gauge ranged from zero to one cell.

The first handoff moved a complete supplied control range into a temporary recorder. The guest can consume only part of that range before finalizing the recorder, so unused candidates were destroyed before later recorder incarnations reached their slots. Commit `6f560a89` fixes that owner: unused nominations stay in the original bounded Recorders book. AddControlMemory issues a range/book/observed-handle-generation receipt, and the existing EndRecording transaction consumes only its exact slot. Immutable shape/device checks execute under that transaction; displaced physical owners return outside the lock before destruction.

Counts, first-instance values, buffer addresses and dispatch dimensions remain on fresh current operations. A cell still qualifies its current Source and stage IO, then captures current banks, descriptors, mappings, pointers and fault receipts. No retained List or native command is substituted. Pending nomination storage remains bounded at 8,192 cells and 1 MiB of metadata. Private physical publications retain their existing shared 256 MiB charge and actual Span lifetime rules.

The normal capture still had 30,346 site builds and 28,608 first packet failures caused by an empty publication owner. Its other first packet failures were 52,779 banks, 5,842 material, 5,197 layout, 2,222 mutable inputs, and 70 windows. It had no code, root, driver, hint, mapping or unretained-publication first failure. These counters are causal first failures, not independent totals of every changed input.

The persistent-book correction has not been measured in this receipt. Whole-list length qualification also remains a visible limit: the 22 length misses may contain unchanged individual cells, but the captured counters do not establish their weight.

## Clock qualification

`normal-control-clock-receipt.json` joins 20 distinct frame IDs between the causal completion trace and player counters, with a 740 ns observed offset spread. Applying that join changes the selected input origin by 20.864 ms, but preserves the original endpoint frames 3407 through 3459. The confirmed endpoint measurement is 52 displayed intervals in 29.298622747 seconds, or **1.774827453 FPS**. It remains a regression against the prior normal baseline; publication/retention improvements alone do not establish a frame-rate win.

`first-cold-clock-receipt.json` joins 25 samples covering 24 distinct frame IDs, with a 2.25 us observed offset spread. Correcting that origin likewise preserves frames 3252 through 3288: 36 intervals in 29.019580448 seconds, or **1.240541712 FPS**. Its native compiler log has repeated begin/end records between contemporaneous HUD/presentation samples inside the selected interval. This supports treating it as a cold preparation run. Those compiler rows have no absolute timestamps, so the receipt does not invent exact per-job CPU overlap or convert elapsed job durations into CPU time.

## Source owners

- `host/src/graphics/guest_shaders/stages/template/sites.rs`: original source/stage-IO variants, each retaining its own publication site.
- `host/src/graphics/guest_shaders/resident/publication/`: independent bank, mapping, window, hint, qualifier and full-packet publications.
- `host/src/graphics/guest_commands/list/procedures/`: compact control products, pending storage and exact receipt qualification.
- `host/src/graphics/guest_commands/buffer/lifecycle.rs`: original control retirement and seal transactions.
- `nvn/src/publication.rs` and `nvn/src/publication/storage.rs`: exclusive physical mutation, retired-slot recycling and bounded storage.
- `host/src/presentation/mod.rs` and `player/src/session.rs`: private presentation clock and logged counters.
