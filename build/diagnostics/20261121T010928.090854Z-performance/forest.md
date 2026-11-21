# Native CPU and page publication in Kokiri

Window 182 shows Link at the Kokiri Talk trail with canopy and ground cover,
matching 005158 window 179 and 005550 window 181. All three runs used the
same native Quality profile, shader compiler, automatic Load input and
private display. This is not physical scanout, input-latency or audio acceptance.

| Capture | Displayed intervals | Seconds | Displayed FPS |
| --- | ---: | ---: | ---: |
| 005158, core lease baseline | 12 | 11.550 | 1.039 |
| 005550, uncached bulk CPU read regression | 5 | 11.946 | 0.419 |
| 010928, corrected bulk route and rebuilt guest | 14 | 11.372 | 1.231 |

In the 12-second candidate capture, 40,681 completed pages committed in 146
contiguous runs. The scheduler answered 364,851 uncontested yields and 7,887
core queries from its live owner and deadline without a kernel transaction.
There were 207 staged CPU readbacks versus 2,641 in 005158 despite more
displayed frames. There were no dropped records or missing GPU results. The
old path also had a timed yield shortcut; these counts are not a before/after
count of lock acquisitions. The frame-rate difference belongs to the batch,
not to any single patch. The game exited zero. Gameplay remains far below target.

Host 902ee8fa, executable f7798e7fb2586390aba68507b17300f541d378dafca304fb1130f519d66a5e34,
verified shader compiler b5ff609285ee76f62a83421f16f6119172ddeee1171276f30caa71f2307255dd.
Guest 9c487c2046a98c8409d74f05bba6da5051113d24b9fb03f4b167366f6c46de37,
ELF build ID 220003aa1f80cc36b947cf5c8248a37816434966. Built on server
from 9505e492, the exact generated inputs and ExeFS of the b67bee31 guest,
31.25 MHz counter and same 105,375 native entries (all three inventories
byte-compared). Strong native core symbol sizes total 74,318,419 bytes,
down from 78,516,665. The hot 70000f0370 core shrank from 4,528 to 3,480 bytes.
Code size is not measured CPU time.
