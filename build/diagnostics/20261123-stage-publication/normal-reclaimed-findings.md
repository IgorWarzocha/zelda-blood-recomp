# Dormant input reclamation: closed normal forest receipt

Run: `20261123T032409.905100Z-performance` on
`63caa9f58c6310784cd4506c0b1277690dd97603`. The integrating owner ran the
unchanged normal executable with automatic power policy and no RGP, Vulkan layers
or GPU operation profiling. The run exited zero without escalation. CPU sampling
and causal tracing began after the original player FPS window. This receipt
contains aggregate counters and timing only; raw traces and sampled process data
remain private.

## Player progress and clock qualification

`normal-reclaimed-clock-receipt.json` joins twenty matching guest-completion frame
IDs to the player `present.counter` log. The CLOCK_MONOTONIC minus private
presentation-clock offset has median 106902459850103 ns and observed spread
1670 ns. The spread is adjacent-call jitter, not a proof of zero clock error.
The controller observation retains its 0.2-second polling bound.

The joined input origin is 287.724404951 private-clock seconds. Both that origin
and the original nominal controller elapsed value select the same input+77..107
endpoint rows: frame 3370 at 365343236200 ns, and frame 3429 at 394672614788 ns.
Thus the unchanged endpoint protocol gives **59 / 29.329378588 =
2.011634846710991 FPS**. There are zero `native.artifact_compile` log rows in the
whole run and between those endpoint rows. This excludes the recorded native
artifact compilation route from that interval; it does not classify every
possible driver task.

This is higher than the earlier clock-joined normal receipt's 1.774827453 FPS,
but below the integrating owner's 2.250741842 FPS reference and far below the
60 FPS goal. Several changes were integrated together; no per-change FPS gain is
attributed here. The 024016 mapped-RGP run was diagnostic and had compile log rows
inside its endpoint interval, so its FPS is not a normal performance comparator.

## Captured interval coverage

`normal-reclaimed-coverage-22.json` records consecutive displayed boundaries
3438 through 3460. The selected 22 completed intervals cover
107301242984920..107312547442534 ns (11.304457614 seconds). Their final boundary
is event ordinal 874463. The complete capture contains 1547715 event rows; its
footer reports 38 frames, zero dropped records and zero missing GPU results.
There are no selected display-order issues or missing-edge qualifications.

Each counter family has its own nearest available edge snapshots. The first
snapshots occur after the first display edge: these are **not** exact bracketing
snapshots. Deltas below belong to their actual measured spans and are never
silently divided by 22 displays.

| Counter family | Actual snapshot span (CLOCK_MONOTONIC ns) | Duration | Samples |
| --- | --- | ---: | ---: |
| Component publication | 107301414364826..107312741175342 | 11.326810516 s | 270 |
| Whole stage packets | 107301432059231..107312732918877 | 11.300859646 s | 109 |
| Control procedure book | 107301391744829..107312715605807 | 11.323860978 s | 133 |

The component span starts 171379906 ns after the selected first boundary and
ends 193732808 ns after the selected last boundary. The complete per-family
bounds, missing-field checks and gauge samples are in
`normal-reclaimed-publications-22.json`.

## Physical input pressure now recycles completed storage

Over the component snapshot span, the original owners published 218120 component
versions and lent 57336 unchanged components. There were 386 publication-buffer
allocations, 146856 recycled slots and two budget declines/unretained publications.
The explicit writes were 23050672 changed-write bytes plus 1589248 initialized
bytes: **24639920 bytes total**, or 2175362.60 bytes/second over the actual span.
The 8192 fallback payload bytes are already included in that total.

The dormant original-owner receipts recorded 29274 nominations, **12656 successful
reclaims**, 15111 dead/revoked receipts, zero borrowed/busy callbacks and zero
refusals. A successful reclaim releases optional StageSite products; it does not
claim that every allocation was immediately destroyed. Current admitted packets
and submitted spans keep their physical ownership through completion.

| Physical-publication observation | 024016 mapped-RGP pressure run | This normal run's late capture |
| --- | ---: | ---: |
| Actual component snapshot duration | 14.496797469 s | 11.326810516 s |
| Publications | 228352 | 218120 |
| Publication-buffer allocations | 69563 | 386 |
| Recycled slots | 47677 | 146856 |
| Unretained publications | 40897 | 2 |
| Explicit write bytes (changed + initialized) | 173753200 | 24639920 |
| Busy checks / retirement checks | 959803 / 1007480 (95.27%) | 43332 / 190188 (22.78%) |

The comparison establishes that the previously observed fallback/allocation
pressure was removed in the combined ownership path. RGP, warm compilation and
other integrated changes differ; this table is not isolated timing attribution.
The older 021154 normal capture had zero allocations/fallbacks but lost most
control nominations, so it is not evidence that retaining more procedures was
free of physical-input pressure.

The conservative publication charge remains 268417280 bytes throughout this
span, close to its unchanged cap. Actual publication-buffer live bytes are
51160832 minimum/end and 51369728 peak, with 49270 buffers at end. Retired slots
range from 15965 to 23475 and end at 18683; they include both busy and available
slots. Dormant pending receipts range from 5429 to 10802 and end at 9168.
A charge is not VRAM usage, and buffer allocations are not `vkAllocateMemory`
call counts. These counters cover the publication owner, not all graphics memory.

## Current procedure handoffs and remaining packet construction

Of 780 attempted current control-slot handoffs, 464 lent at least one cell
(59.49%); 201 of those were partial lends (43.32% of successful handoffs).
The source classified 498 first length mismatches and 19 first kind/shape
mismatches. Those categories **overlap partial lends** and cannot be added to
lends as a denominator. No device, receipt or budget decline occurred.

There were 3670 lent cells among 17353 recorded local programmable cells
(21.15%). Among attempted current cells, 3670 were lent and 10453 were declined.
The latter is a cell population, not a draw, stage-packet or execution count.
The book evicted 76 oldest nominations under the unchanged bound. Pending cells
were 7392..7856, ending at 7392; pending metadata was
819720..923456 bytes, ending at 841872. Physical publications have their separate
global storage charge.

Whole-packet reuse remains a distinct population: **18070 lends / 110593 indexed
packets = 16.34%**, with 92523 builds. First rebuild causes were banks 52108,
empty 26861, material 5860, layout 5287, mutable inputs 2222, windows 183 and
unretained 2. Source, roots, driver, hints and mapping first-reason counters were
zero. These counts identify remaining construction, but do not establish its
wall-time dominance or that differing guest bank values are avoidable.

Source templates had 28056 lends and three builds. Stage sites had 82533 lends
and 28059 builds. The partial handoff preserves the new Parts, current operation
arguments, current source/IO qualification and descriptor/mapping admission;
only the original procedure cells are lent. It is not renewed old list authority.

The native owner's independent same-22 report records 384 new tapes and 5146
replays (93.06%), with zero expired fixed operands and 5542 early physical
returns. That is evidence that stable input/native ownership now reaches usable
native replay. It does not itself establish a frame-time saving.

## CPU samples must retain their diagnostic scope

The preparation-thread direct-IP samples include `Material::measure`, descriptor
footprint traversal and deduplication. Source inspection shows the aggregate
material footprint walk was already gated by active causal diagnostics and
throttled to once per second. Those samples describe perturbation during the late
capture; they cannot explain the preceding uninstrumented FPS window.
`Selections::finish` already skips charge rebuilding for the same material and
published metadata revision. No ordinary repeated material-footprint scan was
established from these symbols.

A separate source change removes inactive periodic report construction while
preserving material-retirement maintenance at its original cadence. It was not
part of this executable and has no measured speedup here. CPU stack coverage is
insufficient to invent parent callers from direct-IP symbols. The independent
native/CPU owner retains the exact sample coverage and remaining leaf families.
