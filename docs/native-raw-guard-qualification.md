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

Removing the broad owner did not establish a read latency or frame-rate
win. Detached loan-to-copy took 0.191 ms at the median and 2.008 ms at p95.
The control's wider raw-loan cohort took 0.139 ms and 0.591 ms respectively.
The cohorts are not directly comparable because the control also includes
ordinary reads and writes. The two traced completion intervals were both
about 2.2 FPS. Neither is an ordinary gameplay benchmark.

One detached page confirmed physical readiness without waiting, then took
206 ms to publish. Its worker processed another page's fallback admission and
queue submission immediately before committing the already-ready raw page.
The next host-side cut is to let a ready raw commit acquire guest memory
independently of fallback admissions or publications that need the SDK owner.
The remaining broad-owner gap and earlier-than-tail producer visibility are
separate work. Neither is closed by this change.
