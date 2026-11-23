# Admitted-bank normal forest qualification

The warm ordinary run `20261123T081824.278726Z-performance` completed at
**2.154314185 FPS** in the original third-input-release +77..107-second window.
It has **zero native compilation rows throughout the run**. Root observed the
same Kokiri Forest position and HUD in the early and final images and confirmed
that the bright angular background patches also occur in the retained baseline.
This qualifies the scene comparison, not complete rendering correctness.

| Required Rust 1.100 run | Exact FPS | Enclosed genuine completions | Span |
| --- | ---: | ---: | ---: |
| Baseline 062812, runtime c6f2e7ae | 2.251853924 | 64 | 28.421026480s |
| Prior 070141, runtime 33e4d32e | 2.038216295 | 59 | 28.946878773s |
| Current 081824, runtime a3ec5084 | 2.154314185 | 63 | 29.243645350s |

The current run is **5.6961% above 070141** and **4.3315% below 062812**.
The remaining baseline gap is unresolved. This single comparison does not
separate run variance from a persistent regression or assign the result to an
individual change. The achieved rate remains far below the 60 FPS goal.

## Clock and workload qualification

The current third release is monotonic 124652065704227 ns. Its target window is
124729065704227..124759065704227ns. The startup clock bridge gives an offset
of 124591758432357..124591758440427ns, an 8070 ns bracket. Both bracket extremes
select the same genuine-present endpoints: frame 3415 at private 137924691588 ns
and frame 3478 at 167168336938 ns. The legacy nominal rule selects the same endpoints
in this run; the baseline and prior exact rules remain separately recorded.

The ordinary 180-second duration, original three-input protocol, gamescope 1920x1080
at 75 Hz, game/profile paths, flags, local shader preparation, CPU budget and memory
limits match both comparison runs. CPU stats are enabled; causal tracing, GPU
operation profiling, GPU memory auditing, driver tracing and extended visual-failure
observation are disabled. Canonical configuration equality excludes only recorded
source/binary identities, run-specific paths and cgroup names, and equivalent
absent/empty driver-trace metadata. The accompanying JSON preserves the settings.

Current source 6a82f16f was clean at build and launch. Its only changes since
a3ec5084 are the required-toolchain preflight and its guide. The executable SHA
is unchanged from the completed warm-ups; the exact native guest SHA is unchanged
across all three compared runs. Compiler identities differ as expected for the
runtime/compiler revisions and are recorded from actual preparation receipts.
Root verified automatic power policy and process closure; PID 2291592 is absent.

## Separate later CPU window

The current CPU samples span 124763475129703..124783484441872ns. Their enclosed
present counters advance 3489→3533, or 44 completions over 19.092188585 seconds.
The baseline CPU window also encloses 44 completions; 070141 encloses 42. These
counts exclude the partial tails of the roughly 20-second sampling windows and
must not be substituted for their full durations or for the earlier FPS window.
All three runs have zero native compilation rows. Detailed CPU owner attribution
and native GPU evidence remain separate consumers of these qualifications.

No cache content, runtime source or device settings were changed for this
analysis. Menu/loading and cold-contaminated warm-ups are excluded. The retained
JSON contains exact endpoints, identities, configuration and scene hashes without
raw game data or sampled stack addresses.
