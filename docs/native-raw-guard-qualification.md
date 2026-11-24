# Native raw page publication

A native read of a guarded page can use its original mapped raw fragments when
live host releases cover every fragment. Admission and commit no longer need
`GuestDevice` for this case. The original writer and the covering releases
still have to complete and pass their fault checks. Commit rechecks exact
release identities, page generation and writer authority before publishing to
guest RAM. Physical writer admission revokes overlapping releases first.

Other pages keep their existing ordered acquisition or readback. Their
admission runs on the worker and returns its original receipt to the broker,
so a blocked admission no longer parks the broker.

If a ready raw commit cannot take the address space immediately, it uses a
separate publication lane with one active credit. Additional ready work stays
at its blocked page head and is dispatched in readiness order. This lane
cannot take the graphics SDK owner or submit GPU work. Both lanes drain
accepted work before shutdown.

## Matched Load captures

Candidate `7caa8960` and the retained #330 control used Rust 1.100, the same
receipt-verified native guest, warm profile, FSR Quality and private Gamescope.
The control was built from `479f5079`, which has the same runtime source as
merged main `96af20ad`. Both four-pulse Load runs reached the same Kokiri
Forest scene, with Link, the NPC, Talk prompt and minimap. Both hosts and
display children exited cleanly. The candidate recorded nonzero audio around
48 kHz with no underruns in the retained five-second audio sample. This does
not qualify sustained audio or responsive movement.

| 12-second diagnostic window | #330 control | Candidate |
| --- | ---: | ---: |
| Completed guest presents | 25 | 26 |
| Successful Vulkan queue calls | 2,022 | 1,974 |
| Direct raw page copies | 9,255 | 8,951 |
| Direct raw page copies without GuestDevice | 0 | 2,661 |

The captures `20261124T123256.050963Z-performance` and
`20261124T123052.707070Z-performance` dropped no records. Inspect the work
counts separately from frame rate. These windows include a scene transition
and are not equal-work samples. The candidate added no producer markers or
queue calls to the detached route. It published 5,037,236 bytes through that
route. There were 2,666 detached loans, of which 150 reached a pending
physical wait. The detached physical-readiness check to actual guard commit
took 0.105 ms at the median and 0.632 ms at p95.

Removing the broad owner alone did not establish a read latency or frame-rate
win. Detached loan-to-copy took 0.191 ms at the median and 2.008 ms at p95.
The control's wider raw-loan cohort took 0.139 ms and 0.591 ms respectively.
The cohorts are not directly comparable because the control also includes
ordinary reads and writes. The two traced completion intervals were both
about 2.2 FPS. Neither is an ordinary gameplay benchmark.

One detached page confirmed physical readiness without waiting, then took
206 ms to publish. Its worker processed another page's fallback admission and
queue submission immediately before committing the already-ready raw page.

## Independent publication

The Rust 1.100 release at `b943591a` reused the same route, settings and
native guest. It reached the same visible Kokiri Forest scene and exited
cleanly. Its 12-second capture `20261124T123928.603907Z-performance` dropped
no records and counted 26 completed guest presents.

| Detached route | Shared worker | Independent worker |
| --- | ---: | ---: |
| Actual raw page copies | 2,661 | 2,494 |
| Readiness to guard release, median | 0.105 ms | 0.184 ms |
| Readiness to guard release, p95 | 0.632 ms | 0.496 ms |
| Readiness to guard release, max | 206 ms | 3.31 ms |

The new lane committed 1,280 of the 2,494 pages. At p95 it took 0.421 ms
to start the worker and another 0.168 ms to acquire the address space, so the
observed graphics wait did not move to either of those edges. The same guest
page and fault byte offset as the 206 ms case again needed a 4 KiB copy. It
published 0.912 ms after readiness. Ordinary fallback work still reached
222 ms. The changed route removed that dependency for ready raw pages, not
the cost for the pages that actually need fallback.

The paired diagnostic windows still ran at about 2.2 FPS. This change does
not qualify earlier-than-tail device release or the game's 60 FPS target.
[#331](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/331) remains the
separate producer-point experiment.
