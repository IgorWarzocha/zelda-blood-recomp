# Raster, mapping-row and guarded-page qualification

PRs #327, #328 and #329 passed the combined original-game gate at source
`6b044aacc5ae5a36bd01e9e82dd365fa7b6b50ec`. This accepts their bounded owning-path
changes. The broader reference checklist items remain open.

## Executed product

The root release build used actual Rust/Cargo 1.100.0, 12 jobs and the shared
75% CPU envelope. The primary memory, vk, nvn and host crates compiled from the
integration checkout. The build completed in 46.900 seconds with unchanged
tracked source. Host SHA-256 was
`3e8b212c65d951ef99333ace5076a0458158120fdec5d1fbe8f901002e9ef1a9`.
The unchanged native guest product was
`f7c573ad5cbc7b540bb4fb1af6b24ba84398af1a3768967488221470c6db3675`.
The actual preparation receipt retained compiler identity
`88835d3c4861ba1b9848ed277fd0266f58db4ea6e68c7fd194177f3ae4ef177a`.

The original profile and existing caches were retained. Preparation completed
at 10.510 seconds and the first guest image was presented at 19.318 seconds.
Two original window captures at 78.538 and 108.764 seconds show Kokiri Forest,
Link, an NPC, terrain and foliage. The later capture includes the location
title, Talk prompt and HUD. Existing white fairy shapes remain. Their actual
capture timestamps bracket the 23.992-second CPU sample interval. This checks
the observed scene, not every frame or every graphics state transition.

## Reached work

| Owner | Original-run evidence | Qualification |
| --- | --- | --- |
| Graphics executable preparation | 41,215 retained records; 1,937 created PSOs, comprising 1,024 resident and 913 driver-prepared; 38,329 duplicates and 949 incompatible records | No missing current stage, errors, pressure retry or deferral. The previous gate created 6,821 PSOs from a different inventory. Warm caches and changed inventories prevent a controlled startup-time comparison. |
| Compute preparation | 248 selected, cache-hit and installed products; zero failed | Existing current artifacts were consumed. This gate is warm and does not repeat the preceding cold shader qualification. |
| Stage window products | 47,896 complete-product loans; 98,759 builds; 1,242,779 successful row loans; 273,880 original coverage attempts; 273,756 row admissions | Sums from 203 captured per-preparation summaries, all complete. They establish positive reached work, not total interval coverage. |
| Current physical uses | 1,516,597 piece uses and directory rows | Current directory construction remains real work. No exact sparse/multi-row loan was recorded in these summaries. |
| Guard queries and harvesting | 84 stacks include GuardedPages overlap, 89 CpuGuard overlap, 104 NativeWatch harvest and 37 harvest_spans | Overlapping sampled stack incidences establish execution. They are not call counts, exclusive time or an isolated improvement. |

The CPU export retained 10,487 records with no LOST marker. The 16-second whole
trace contains 33 guest-completion rows and no missing GPU result, but dropped
2,814 records. Its captured work counts are lower bounds; missing causal edges
and full-interval latency must not be inferred. No isolated FPS benefit is
claimed for this combined batch.

## Lifecycle

The original host and compositor each exited with code 0. The runner retained
the original child wait receipt, signalled only the admitted original host and
did not escalate. Shutdown took 3.054 seconds. The exact owned slice was inactive
and empty afterward. Its kernel memory peak was 13,263,777,792 bytes, with zero
high, max or OOM events and zero peak swap.

The frozen executable, original trace, CPU export, images and complete private
receipts remain with run `20261124T051207.358476Z-performance`. The public
[qualification receipt](../build/diagnostics/20261124-raster-window-guard/qualification.json)
contains bounded provenance and counts.

Owning-path notes: [mapping rows](stage-window-row-loans.md),
[guarded-page queries](guarded-page-queries.md),
[raster parameters](graphics-raster-parameter-ownership.md).
