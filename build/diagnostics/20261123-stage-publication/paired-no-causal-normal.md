# Matched normal runs without causal instrumentation

## Result

Using the same original nominal input +77..107-second endpoint rule, the current
runtime records **2.014465882 FPS**, versus **2.242942398 FPS** for the baseline.
The current observation is **10.19% lower**. Both runs have zero native artifact
compilation log rows, including their selected FPS windows. This pair confirms
that the remaining difference is present with whole causal instrumentation
disabled; it does not attribute that difference to one individual runtime change.

| Run | Runtime / recorded source | Input-complete elapsed | First / last frame | Completed intervals / private-clock duration | Nominal FPS |
|---|---|---:|---|---|---:|
| 045140 | 61bd1e73 / 71e1bcd7 | 56.943848403 s | 3397 / 3454 | 57 / 28.295341466 s | 2.014465882 |
| 050042 | c6f2e7ae / 6ad1bc06 | 56.936774993 s | 3434 / 3498 | 64 / 28.533947219 s | 2.242942398 |

Current endpoints are private present times 134822528866 and 163117870332 ns,
at game.err lines 10071 and 10157. Baseline endpoints are 134665540634 and
163199487853 ns, at lines 10041 and 10128. The [paired receipt](paired-no-causal-normal.json)
retains the exact source, executable and guest-code hashes, endpoint values,
input events, sampling times and shared options.

## Clock qualification

Each interval duration is measured exactly within that process's private present
clock. Selection of the endpoints is **nominal**, because the protocol applies
the runner's input-complete elapsed value to that private clock.

The source owner, `host/src/presentation/mod.rs::now_ns`, uses an unexported
`OnceLock<Instant>` origin. Neither run has a same-frame completion/monotonic
bridge. Screenshot metadata contains tight wall/monotonic pairs, but the adjacent
`hud.live` wall timestamp is a later heartbeat, and displayed presentation age
is rounded to 0.1 seconds. These facts do not reconstruct the exact private origin.
The earlier causal runs' offsets are not transferred to either process.

The input-complete endpoint means the runner's release of its third automatic
A press. The later CPU profiler deliberately uses the third press itself as its
load edge. The receipt keeps those definitions separate. No window was shifted
to improve either result.

## Matched configuration and acceptance scope

The baseline branch differs from c6f2e7ae only in `tools/profile_causal.py` and
the tools guidance file. Its runtime was not backported from the current branch.
Both recorded sources are clean, and each retained host ELF matches its manifest.
The compiled guest-code hash and effective recorded runtime flags match.

Both use performance mode, three automatic A pulses, a 32-second input delay,
a 180-second run budget and a 900-second preparation budget. GPU operation profiling
and causal profiling are disabled. The current manifest's extra
`driver_trace={}` field is metadata; the relevant trace environment was empty.
Neither run has a causal TSV or trigger file, and both profiler receipts confirm
causal instrumentation remained unconfigured and inactive.

The later CPU sample uses the same PID-scoped 199 Hz user-plus-kernel event,
16 KiB DWARF stack capture, CLOCK_MONOTONIC timestamps and identical libdw decoder
binary. Sampling starts after the third A press +110 seconds and lasts about 20
seconds. Decoder exports occur after the runner exits. Perf's recorded return
code is the expected SIGINT termination (-2); both text exports return zero.
Both game runners exit zero without escalation.

The recorded run commands request no GPU power-policy override; verification
reports `dpm_restore=not-run`. Root's separate device-policy and scene receipts
supply those observations. Counter or process completion alone is not visual
acceptance, and this pair does not resolve the older intermittent pool4036 fault.

## Counter limits

No publication, stage-template, control-owner or ordered-batch snapshots were
captured. There is no first 22 causal-window comparison for this pair. The ordinary
exit callback CPU report covers the first displayed-present 60 seconds, not these
FPS endpoints or the later perf sample. The independent retained-ELF CPU analysis
owns the comparison of ordinary worker costs; its results should not be replaced
by the diagnostic footprint measurements from previous causal captures.
