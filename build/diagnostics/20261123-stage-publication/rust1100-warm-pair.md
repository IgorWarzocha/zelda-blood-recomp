# Required Rust 1.100 warm forest comparison

The pinned validation pair is baseline `20261123T062812.515185Z-performance`
and candidate `20261123T055557.919588Z-performance`. Both retained executables
identify Rust 1.100.0 and LLD 23.1.5. The candidate remains **9.710% slower** under
the actual input-release clock rule. These runs supersede the earlier cross-toolchain
comparisons as the acceptance pair for the publication work.

| Measurement | Baseline runtime c6f2e7ae | Candidate runtime 09121f92 |
| --- | ---: | ---: |
| Recorded clean source | 3ef672b0 | 09121f92 |
| Exact selected present counters | 3420 to 3484 | 3370 to 3429 |
| Genuine presents / endpoint seconds | 64 / 28.421026480 | 59 / 29.018330915 |
| Exact FPS | 2.251853924 | 2.033197573 |
| Legacy nominal FPS | 2.255740895 | 2.033197573 |
| Native compile markers between FPS endpoints | 0 | 0 |
| Native compile markers during later CPU window | 0 | 0 |
| All recording-worker CPU samples | 765 | 910 |
| Original materializer / replacement publication samples | 522 | 697 |

## Clock and run qualification

The exact selection is the actual third-A release plus 77 to 107 seconds. Baseline
release is 118001756097442 ns; its private-present-to-monotonic offset is bounded by
117945028041633 to 117945028046823 ns. Candidate release is 116067588909881 ns, with
offset 116010498416771 to 116010498423361 ns. Both selections remain unchanged at
both ends of the complete bridge uncertainty interval.

Baseline private present endpoints are 134585386095 and 163006412575 ns. Candidate
endpoints are 134863382789 and 163881713704 ns. The legacy nominal rule selects two
additional baseline presents, ending at frame 3486 and 163844065651 ns. Its resulting
9.866% deficit is recorded separately; it is not substituted for the exact rule.

The baseline contains no native compiler rows anywhere in the run. The candidate
contains two successful startup jobs, both finished between private present times
66.528686796 and 67.538557452 seconds, well before either measured window. The cold
baseline 061830 is excluded: it contains 24 compile rows between FPS endpoints and 8
between enclosed CPU-window present endpoints. Cold candidate 054158 is likewise
excluded; its exact contamination receipt remains in dense-cold-warm-qualification.

Effective workload flags, CPU quota, memory limits and input protocol match. Both
use 75% of 16 available CPUs, equivalent to 12 CPUs, and the same memory limits. The
only compared metadata differences are run-specific cgroup slice names and an empty
candidate `driver_trace` object absent from older tooling. Neither enables driver
tracing. Both use normal power policy, no RGP, no operation profiling and no causal
capture. Root separately observed the forest and owns those scene/power receipts.
Both runners exited 0 without escalation. No selected shader-fault marker appears.
The JSON retains source/host/guest/compiler hashes and all bounded clock facts.

The later CPU windows are 118112582668433 to 118132591644258 ns for the baseline and
116178842587318 to 116198851720241 ns for the candidate. They are not the earlier
FPS window. The supported libunwind decoder and each retained ELF recover the
worker callers; no current rebuilt ELF is used for attribution.

## Equivalent publication owners

The baseline's 522 materialization samples include 115 at guest window mapping,
55 at guest-bank binding,74 at native material construction and30 at lookup.
Its combined packed-write callsite has 151 samples. Resolving the deeper original
`Roots::write` frame accounts for 150 of them: 129 at directory partitioning, 11 at
private-bank iteration/writes, 3 at hint construction, 1 at directory appending,
1 at root-word writing and 5 elsewhere in that owner.

The candidate's 697 publication samples include 215 under Windows binding, 161 under
bank binding, 97 under native material construction, 29 under lookup, 21 at dense
root publication and 14 under hints. Windows includes the changed partitioning,
directory publication and its mapping proof, so it must not be compared only to
the old 115 mapping samples. The candidate has 12 named partitioning samples, a
substantial reduction from the old 129 nested samples. Its sparse-bank retention
and optional whole-packet ownership add work that the original direct packed write
did not perform.

Candidate whole-packet aggregate proof capture has 31 samples, identity capture 19
and release of the prior retained packet 26. Source inspection established that
the first two products were constructed even for packets explicitly ineligible
for whole-packet lending. Commit 3ff8699a separates immutable code Facts and
constructs the packet/identity/proof product only when eligible. The samples do
not identify the fraction attributable to ineligible calls, so they are not an
FPS prediction. Bank/window/lookup authority and all current admission checks
remain intact. Root owns the combined actual build and next forest validation.
