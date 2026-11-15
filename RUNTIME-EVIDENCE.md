# Runtime evidence

Updated 2026-11-15 UTC. This summary accompanies the tracked raw evidence for
implementation agents in this private repository. Times below are seconds since
each run started. Captures live under `build/diagnostics/<run-id>`.

## What works and what does not

The movie, title menu, save selection and load confirmation have been inspected
in the running game. The latest intro run presents a 1920x1080 guest image and
reaches about 40 to 42 guest FPS on the title screen. Igor manually enabled
fullscreen and confirmed that it looked correct. Earlier observations were
35 to 38 and 21 to 23 FPS. Save menus
previously ran at about 13 to 14 FPS and have not been rechecked with the latest
counter-read changes. These are bounded game observations, not a complete
before/after performance characterisation. Neither full-speed 60 FPS nor playable
forest gameplay has been established. Black loading frames and presentation
counters are not gameplay acceptance.

The earlier `124642` run uses revision `35932f2a`. Its combined release build
passed in 43.73 seconds with zero Rust warnings. Startup and live compilation
were configured on the desktop, with no server transport variables or session.
Preparation completed at 4.12 seconds and the first guest image appeared at
15.99 seconds. The inspected title rendered correctly at about 41.5 FPS.
All 1,439 retained graphics stage artifacts were warm. A separate batch joined
and installed all 142 retained complete graphics pipelines before readiness,
with zero unavailable products. This was existing-cache preparation, not a
whole-game shader-generation run or proof of complete variant coverage.

Loading again failed with a real SIGABRT at about 130 seconds. The fault was a
canonical buffer publication conflict in backing 1959, not the preceding
missing nested shader read. At byte zero of storage `0x29bb41000`, current CPU
data was `00`, the expected seed was `0e`, previous GPU data was `00` and the
new GPU value was `1e`. The retained native-input lineage was exercised, but
this bounded absence of the old read fault does not establish its resolution.
No forest gameplay, 60 FPS acceptance or correct FSR pixels were established.

The clean eight-frame menu capture had eight WSI acquisitions. Image preparation
still consumed 51.8 ms, compared with 52.7 ms in `120455`. No pacing improvement
is established. Source tracing shows the phase labelled CPU-owner refresh also
contains allocation and buffer-to-image import. Actual resident refresh is
small. The import's full 15 MiB conflict-baseline read is the next identified
cost, so the earlier attribution to repeated CPU refresh was incomplete.

## Recent game acceptance

The short-movie gate at `183409` exercised native v16 with host `64b84108`.
The release build passed in 45.02 seconds with zero warnings after fixing two
typed-view diagnostic consumers. The 45-second movie window used the normal
decoder default, which selected dav1d with 12 threads. Early visible movie
samples were about 15 to 21 FPS. Later samples reached 38.6 to 41.5 FPS.
The same-host v15 control at `183541` also ran about 13 to 20 FPS in its early
movie window. This does not establish a v16 regression or improvement. Both
runs ended normally. Neither attempted forest gameplay.

The v16 run's eight-frame causal trace completed without dropped records or
missing GPU results. Guest-present intervals were 36 to 112 ms, with native
GPU envelopes of 12 to 18 ms. These envelopes include dependencies and are not
GPU busy time. Its 79 device-wide telemetry samples averaged 33.8 percent busy
and 29.6 W. Kernel memory peaked at 6,836,633,600 bytes, with zero memory-high
events or OOM events. Neither movie run had live shader compilation, so neither
exercised the new adaptive admission policy or compared live worker counts.

Igor's earlier 48 FPS observation is retained as the historical baseline.
`111514/window-40.png` shows the moonlit intro at 48.3 guest FPS and 48.2 movie
FPS, with a 13.9 ms GPU span. That run used Vulkan Video decoding explicitly.
The newer runs had silently returned to CPU decoding because the hardware path
was still opt-in. `75f2b6df` promotes Vulkan Video to the default, retaining
visible capability fallback at open and an explicit dav1d override.

The combined `85acf7bf` release gate passed in 46.76 seconds with zero warnings.
Run `184330` then confirmed Vulkan Video selection with the decoder override
unset. The 40-second v16 movie check still ran slowly, with early samples around
13 to 20 FPS and a later 41.4 FPS sample. Hardware decoding alone did not
recover the historical 48 FPS. Through 512 delivered pictures, decoder lookahead
remained ready with two pictures and four queued packets. Consumer wait stayed
at 16,995 microseconds total since picture two. Eight causal calls spent only
0.859 ms in decoder acquisition and 3.209 ms in plane copies, while delivery
intervals ranged from about 69 to 166 ms. These are wall-clock scopes, not CPU
attribution. The remaining delay is outside decoder acquisition. Kernel memory
peaked at 5,312,106,496 bytes with zero memory-high events or OOM events.
Recovering to 41 FPS is not an improvement over the captured 48 FPS baseline.

The 20-second `184642` control loaded the original v13 library on the same
`85acf7bf` host with hardware decoding. Its early movie delivery samples were
also slow, roughly 6 to 19 FPS. Reverting the native library alone did not
restore the old result. This control and the preceding 40-second v16 hardware
run completed the bounded comparison. No additional baseline rerun was made.

Safe logs, manifests, memory snapshots and selected images accompany both
short-movie runs. Full causal traces and captured pipeline inventories remain
private.

The next combined gate at `63682d47` passed in 47.95 seconds with zero warnings.
An initial gate failed on private presentation ownership access, corrected by
that revision. Run `185404` exercised the general resource, dependency tracking,
kernel scheduling, ready-picture acquisition and presentation changes together.
The 40-second v16 movie check ended normally. Inspected moon and title captures
rendered correctly at 19.0 and 21.8 FPS. Most early samples remained around
16 to 22 FPS, with a later peak of 42.7 and a final sample of 34.3 FPS. This
does not recover the historical 48 FPS or establish a combined FPS gain.
Kernel memory peaked at 5,369,233,408 bytes with no memory-high or OOM events.

The ready-picture acquisition change is active in the captured real path.
Seven acquisitions totalled 0.673 ms with a 0.191 ms maximum and no scheduler
parks inside acquisition. The earlier eight-call capture totalled 8.085 ms
with a 3.296 ms maximum. These unequal captured windows demonstrate removal
of that handoff cost, not an isolated FPS improvement. The decoder remained
supplied with two ready pictures. General producer and replay costs remain.
Safe raw evidence accompanies this run. Its full causal trace remains private.

The `d6ebc6fe` gate passed in 44.02 seconds with zero warnings after correcting
closure argument inference in the ready-submit path. Run `190250` combined
ready-submit admission, checked CPU-copy setup, contained same-operation CPU
input reuse and a shorter CPU quota period. Both the run and shared parent
verified `cpu.max=120000 10000`, preserving the 12 CPU-equivalent ceiling.
The 40-second movie ended normally. Inspected moon and title captures showed
14.8 and 32.6 movie FPS. Early samples remained around 14 to 21 FPS, with later
samples around 44 FPS. Neither historical 48 FPS recovery nor 60 FPS is established.

The quota change is retained for its observed scheduling effect. Replay samples
of at least 10 ms ending in the last 10 ms of each 100 ms period fell from
25 of 51 to 4 of 27. This combined comparison is not isolated FPS evidence.
The run accumulated 2,689 throttled periods and 29,219,112 throttled microseconds.
Those are cgroup accounting values, not elapsed wall time lost. The older run
did not retain CPU throttling counters, so their reduction cannot be claimed.

The contained-input reuse receipt appeared in the actual game. Sixteen media
submit calls totalled 1.628 ms, compared with 14.418 ms in the previous capture,
with no scheduler parks inside submit or acquire. Decoder lookahead stayed
supplied. Kernel memory peaked at 5,392,764,928 bytes with no memory-high or OOM
events. Safe logs, quota snapshots and selected captures accompany the run.

Igor requested a 5 ms quota experiment. `af4810ef` changed only the quota policy,
using the same built host and v16 guest library. Run `190634` verified
`cpu.max=60000 5000` in both cgroups and completed a 20-second movie window.
Movie delivery remained around 12 to 20 FPS, while guest presentation repeatedly
fell to roughly 0.4 to 5 FPS with image ages above one second. The inspected
`window-36.png` showed the dim moon scene at 5.1 guest and 11.8 movie FPS.
This was worse pacing, so the 5 ms setting was rejected in favour of 10 ms.
No additional timing loop was run. The run and previous 40-second window
complete the bounded comparison. The shorter window does not compare title FPS.
Raw evidence records the failed experiment rather than claiming an improvement.

## Instruction profiling and shader-analysis contention

Timing scopes and saved checkpoint PCs did not identify the code consuming CPU.
The first official `perf` attachment at `191335` failed with permission denied.
The privileged five-second `191714` capture succeeded without changing system
security settings. It recorded 5,410 user CPU samples with none lost. Source
analysis workers accounted for 91.70 percent. Scalar bank updates in block
entry accounted for 84.30 percent, with 78.95 percent of all samples attributed
to the inline atomic update used by `fresh_identity`.

`47022bbf` reserves disjoint blocks of 4,096 unique odd identities per analysis
thread. It preserves uniqueness and checked exhaustion without sharing shader
facts or dropping analysis work. This removes per-identity contention on the
single global counter. The owning source is part of compiler identity, so the
normal compiler ID changed to
`5d74bac4fcd11080025c9a3a2e5e05b78d116075aff6cefe8f65b71d321d4ec0`.
Old artifacts were retained without aliases. The native v16 library is unchanged.

The `5502c235` release gate passed in 47.25 seconds with zero warnings. The first
new-identity run at `192406` performed legitimate cold preparation, reaching
ready at 100.2 seconds and first guest presentation at 111.7 seconds. The
40-second movie window ended normally with correct inspected moon and title
pixels. The dim moon capture showed 27.3 movie FPS and 29.2 percent CPU usage.
A brighter moon capture showed 34.9 FPS and 15.3 percent CPU usage. Earlier
slow captures had reached roughly 75 percent CPU usage. Later delivery peaked
at 48.5 FPS and settled around 42 to 43 FPS. This is a useful CPU-cost reduction,
not sustained 60 FPS or recovery of the historical 48 FPS moon-scene result.
Kernel memory peaked at 5,433,520,128 bytes with no memory-high or OOM events.

The warm `192733` follow-up reached readiness at 4.9 seconds and first guest
presentation at 16.4 seconds. Its 20-second diagnostic window completed another
five-second privileged profile. Its early movie samples were around 21 to
34 FPS. Profiling overhead and unequal scenes prevent comparing its end counter
with the preceding title peak. The new profile is for attributing remaining
CPU cost, not FPS acceptance. Safe aggregates, raw run logs and selected captures
are published. Raw perf recordings, native maps and address-bearing stacks
remain private.

The next combined gate at `78436433` passed in 50.43 seconds with zero warnings.
It includes `e2e594bf`, which performs register-page copy-on-write admission once
per changed page instead of once per changed word. Vulkan pure-transfer
recording also preserves graphics bindings that copies and barriers do not
modify. Compiler identity changed normally to
`46972637aab4fc0933ab5f23a4fde87489cd10161ec9db0d3334b3cbe30299b0`.

Run `193356` completed cold preparation at 99.7 seconds and first guest
presentation at 111.2 seconds. Fourteen optimiser subprocess allocation failures
recovered through their bounded retries. None was a game-process crash. The
40-second movie window ended normally. Inspected dim and bright moon captures
showed 24.7 and 35.7 movie FPS. Later delivery peaked at 48.4 and settled near
42 to 43 FPS. There is no clear additional FPS gain from this batch. Kernel
memory peaked at 5,431,197,696 bytes without memory-high or OOM events.

The warm `193801` 20-second diagnostic run reached readiness at 4.9 seconds and
first presentation at 16.3 seconds. Both its bounded frame trace and five-second
official CPU profile completed. The CPU samples began about 701 ms after the
frame trace ended, so they cannot establish sample-to-ticket attribution.
Thread-level correlations must remain labelled as such. The two windows are
retained privately for analysis. Safe raw run evidence accompanies both runs.

The attempted `194320` alignment also failed. The parent published the run path
to the watcher late, so profiling began after the traced frames. Moving a scene
checkpoint earlier did not fix that manual handoff. `profile_causal.py` now
launches the ordinary unprivileged runner itself and enables official perf
events before creating the manual causal trigger. Privilege is limited to perf
and returning ownership of its private data file.

The first controller attempt at `194921` stopped before triggering because its
acknowledgement parser omitted perf's terminating NUL byte. `f39ad444` fixes the
protocol boundary using the official five-byte acknowledgement. The `195213`
attempt then recorded 18,254 raw instruction-pointer samples without reported
loss. Their measured monotonic bounds fully enclose the bounded frame trace.
This establishes actual overlap, rather than inferring it from process startup.

The aligned join identifies CPU replay work inside the long replay intervals,
including Vulkan dependency access sorting and buffer-range bookkeeping.
Thirteen and fifteen CPU samples fell inside the two inspected replay
windows. This is not a driver-wait attribution. Separate producer starvation
windows had very few CPU samples and explicit guest parking, so a CPU hot-loop
claim would be unsupported. The first 12.831 ms guest gate was notified by
another guest thread and returned 0.198 ms after notification. Other gates were
also notified by real guest threads. That does not establish a scheduler defect.
Owners are following the work performed by those wakers while implementing
the measured dependency-bookkeeping cut. No 60 FPS result is
claimed from this diagnostic capture. Failed attempts and successful run logs
are published alongside safe summaries. Raw samples and causal records remain
private.

The `cd231d1e` combined release gate passed in 48.50 seconds with zero warnings.
It includes the contiguous Vulkan hazard intervals from `21023e73` and input
seed metadata changes from `17bd23ec`. Compiler identity remained `46972637...`.
Run `195959` reached readiness at 4.9 seconds and first guest presentation at
16.3 seconds. The seed-drain receipt confirms that path executed. The 40-second
movie window ended normally, with inspected moon and settled title captures at
26.7 and 42.2 movie FPS. Later movie delivery peaked at 47.9 and remained near
42 FPS. Some late guest-presentation samples dropped to about 10 to 20 FPS
while movie delivery stayed near 42 FPS. That divergence is not smooth output
acceptance and must not be concealed by the delivery counter. Kernel memory
peaked at 5,368,274,944 bytes with no memory-high or OOM events.

For the requested cloud analysis pack, `ce05ce7d` adds bounded NVN CPU-operation
and actual memory-mutex wait, acquisition and release observations. Its combined
diagnostic build at `893ee8c4` passed in 44.94 seconds with zero warnings and the
same shader identity. Run `201153` collected deeper CPU stacks, scheduler wakes,
futex events and quota pressure alongside those hooks. The hook trace contains
12,651 complete lock observations with no unmatched phases. Its broad futex
stack recorder lost 80.98 percent of events, so that stream cannot establish a
complete wait chain. The corrected `202033` collection separates lightweight
futex events from filtered deep wait-entry stacks. Its four exports completed
without loss warnings. The bounded hook trace contains 14,759 complete lock
observations, with a maximum observed wait of 0.870 ms.

The final `203715` whole-run collection records 746,030 events across 60.0205
seconds, including 1,967 guest frame intervals, with zero dropped records and
zero missing GPU results. Continuous CPU samples and process-attached scheduler
events span about 79.3 seconds and cover the entire frame trace. Their exports
completed without loss warnings. Process-attached scheduler events are not a
complete system-wide off-CPU trace; the focused collection supplies the broader
waker evidence. Safe completeness dossiers record the exact boundaries.

The optional screen-video recorder failed its foreground-window check, so no
video is included or claimed. Screenshots and machine-readable traces are the
analysis evidence. Instrumented timing is not an FPS comparison or 60 FPS
acceptance. The requested private analysis archive excludes game binaries,
saves, credentials and raw perf stack-memory recordings.

Run `170555` used revision `3c39adc7`, native v14 and compiler
`33668788f4a5a6fc4a69601be63a69513101713d8f83d029d8896187c72343ee`.
The combined release gate passed in 48.38 seconds with zero warnings. Startup
and live compilation remained desktop-only. The shared loading surface and
HUD without the refresh-rate row were inspected in the actual game.

Startup preparation reached ready at 6.154 seconds, with all 97 compute requests
warm and zero cold requests. First guest presentation was at 17.964 seconds.
The title rendered correctly at about 42.3 guest FPS and 42.2 movie FPS.
This fixes the previous launch-policy mismatch: `165719` had implicitly disabled
SPIR-V optimisation while offline products used optimisation. That run rebuilt
94 of 97 compute requests and reached ready at 79.849 seconds. Optimisation now
defaults on, explicit disabling retains separate keys, and the launch manifest
records the effective policy. No compiler identity alias or cache clearing was used.

Forest loading still failed acceptance. After six automatic A presses, the
window remained black. At 202 seconds the independent HUD reported no guest
presentation for 56.9 seconds. The runner deliberately interrupted at about
203 seconds for all-thread GDB capture. This was a captured budget interruption,
not SIGABRT or successful gameplay. The final replay thread was waiting in
`host::graphics::worker::pump`, and one driver worker was idle in `Queue::pop`.
The last log entry queued a required graphics pipeline. This snapshot does not
establish a texture-proof stall or a driver-wide deadlock. The earlier `165719`
snapshot caught texture source proof work while both driver workers were idle.
Its logical resource-feed byte counts include GPU copies and are not measured
CPU staging traffic. Resource-proof reuse and live compilation admission remain
separate implementation scopes. Neither forest gameplay nor 60 FPS is established.

Both runs exercised native v14. Neither reproduced the earlier canonical
publication SIGABRT within its captured window. That bounded absence is not
proof that every publication conflict is resolved. Raw logs, stacks, metadata
and selected captures accompany both runs.

The next run, `172506`, used revision `8536fb98` with the same native library,
compiler identity and optimisation policy. Its combined release build passed in
47.49 seconds with zero warnings. Live allocation was explicitly configured for
16 workers, including one required driver lane and up to 15 predicted lanes.
Actual driver concurrency peaked at one, with one completed call taking
6.171 seconds. Two isolated CPU shader jobs were observed, each with one active
supervisor and neither anticipated. Increasing the configured ceiling did not
establish actual parallel throughput. The live lookahead feed remains unfinished.

The title rendered correctly at about 42.5 guest FPS. Forest loading remained
black with guest presentation stalled for 57.9 seconds at capture. The runner
deliberately interrupted at about 206 seconds. The final replay thread was
parked and driver thread 199 was inside RADV graphics pipeline creation.
Kernel memory peak was 14,894,288,896 bytes, with zero OOM events. This is not
evidence that 16 simultaneous compiler jobs fit, because they did not run.
Retained startup graphics products had increased from 273 to 402, so the two
runs do not provide a controlled cold-compilation throughput comparison.

Per-process DRM graphics-engine time advanced by about 50.4% of wall time over
seconds 40 to 80, and 8.2% over seconds 146 to 206. These are engine-busy ratios
from cumulative `drm-engine-gfx`, not shader-unit occupancy or VRAM utilisation.
They support investigating work supply rather than assuming GPU saturation.
The detile workspace change retained 18,986 of its first 32,768 source feeds,
avoiding 51.28 GB of logical copies. That demonstrates reuse, not a measured
frame-rate improvement. No playable forest or 60 FPS acceptance was obtained.

Igor requested an alternate intro comparison using New Game. Run `173236`
reused the exact `8536fb98` executable from `172506` while the next lookahead
change was being implemented. After inspecting New Game and its overwrite
warning, the original save and transaction were archived and all 16 file
checksums verified before confirming Start. The original files were restored
and verified after the game exited. Save bytes and that archive remain private.

The alternate castle-tapestry intro rendered correctly. At 176 seconds it
delivered about 25.3 movie FPS and 25.2 guest FPS. Later observations reached
about 33 to 34 FPS, still below full speed. All 94 compute and 404 graphics
pipelines remained installed, with zero live cold CPU shader jobs and zero
queued live driver compilation jobs throughout this run. This exposes movie
slowdown without concurrent shader compilation. Per-process DRM graphics-engine
time advanced by 36.1% of wall time over seconds 150 to 176. The final replay
thread was waiting in the host pump. The runner deliberately interrupted at
about 268 seconds, with the movie still progressing. Read-only device telemetry
covered the first guest-present minute, not the later alternate movie interval.
This contrast does not establish decoder, guest CPU or GPU dependency ownership
of the lost time. The separate live compilation feed work remains necessary for
forest loading. No playable forest or 60 FPS acceptance was obtained here.

Run `174119` exercised the next live feed implementation, `2c703422` with
diagnostic formatting correction `f7851acf`. The combined release retry passed
in 46.16 seconds with zero warnings. The preceding build failed because the
diagnostic called `to_string` on an error without `Display`; it now uses `Debug`.
The manifest revision is `a7067d6d`, containing both changes. Later lifecycle
source edits were not built into this run.

Lookahead crossed execution-only event and engine-switch records in a binding
shadow, leaving real execution and resource validation intact. Actual driver
concurrency reached four, versus one in `172506`. It queued six predicted driver
jobs and spawned 33 live CPU shader supervisors over the run, not simultaneously.
Forest loading still remained black, with guest presentation stalled for about
57 seconds before the deliberate 203-second interruption. No gameplay gain is
established by the higher admitted concurrency.

Late driver admission reported about 752 MB available against a 2.097 GB reserve,
with four jobs active and further predictions waiting. GDB caught one admission
sleeper, another thread inside `mallinfo2` during pressure evaluation, and several
RADV creation calls. Kernel memory peak was 21,455,785,984 bytes. CPU admission
`WouldBlock` also appeared as cached anticipated-shader failures, an incorrect
terminal treatment of temporary pressure. The live owner is fixing that boundary
without removing whole-job memory admission.

Read-only GPU telemetry sampled seconds 107.9 to 167.5, during the forest attempt.
Across 136 device-wide samples, busy percentage had median 12, mean 13.1 and
maximum 53. This is direct evidence of low GPU activity during that interval,
not evidence that higher clocks alone would resolve the work-supply problem.

The latest clean v15 run, `180637`, **failed whole-game acceptance and froze
Igor's desktop badly enough that he killed it**. The runner recorded a window
capture timeout at 235.5 seconds and eventually exited with failure. This was
not a successful benchmark or a deliberate budget interruption. Its GDB file
contains no usable final thread stacks.

The admitted driver peak reached 14 concurrent jobs. Ten driver returns were
reported and no CPU credit waits became cached shader failures. Those are local
mechanism observations, not a performance win. The last driver receipt reported
13 calls running with only 1.594 GB reserved. Available headroom reached zero.
Process sampled RSS reached 22.80 GiB. The kernel cgroup peak was
23,396,626,432 bytes, with 253,837 `memory.high` events and zero OOM events or
OOM kills. The peak sample included 17.668 GB anonymous memory and 5.489 GB file
memory, of which 5.477 GB was shared memory. This establishes severe memory
pressure despite the absence of an OOM kill. The live owner is correcting real
driver-memory accounting and testing worker settings, rather than treating
the larger worker count as an optimisation by itself.

The native v15 library used in that run retained all 105,375 v14 entries and
exercised the merged leaf-call path, but no playable forest or FPS improvement
was established. The separate v16 library is built with Cranelift 0.137.1 and
guarded transitive summaries. It retains the same entry set, v15 inventory order
and byte-identical guest dispatch tables. All three native objects were rebuilt;
551 baseline C objects were reused after exact content and toolchain checks.
v16 SHA256 is `786e190dffb78700396574486005f72ccbbe476484f4a9c10a04b6f918b249f2`.
Its build evidence is in `build/diagnostics/20261115-native-v16`. It has not yet
been executed in the game. v14 and v15 remain available.

Private lifecycle captures now distinguish recorded phase use from retained
executor catalog entries. All 14 sources and 13 exact PSO keys sampled in an
early movie window also appeared in title, confirmation and save-selection
windows. All 13 movie PSOs remained catalogued later. In the failed load capture,
the sampled loading transition shared two sources and one PSO with the early
movie; a later blank stalled-output window shared none of those sampled movie
identities. The movie PSOs still remained catalogued. Menus retained their
background movie, so this does not identify decoder shaders or prove whole-game
reuse. Guest program finalization is distinct from cached executable retirement
and physical Vulkan destruction. Bounded aggregate receipts accompany the private
traces; captured inventories and game inputs remain private.

## Offline preparation and recovery

The `131932` offline run used frozen producer `b3f4ead8` and compiler
`33668788f4a5a6fc4a69601be63a69513101713d8f83d029d8896187c72343ee`.
Fresh archive discovery found 110,608 declared program groups, 200,875 stage
declarations and 56,304 unique sources. The preparation plan contained 57,851
jobs, including 107 recorded compute recipes and 1,440 graphics jobs. Classification
receipts are not compiled shaders or evidence of exhaustive variant coverage.
The captured producer log reports ten source workers and ten overlapping admitted
compiler-job intervals. This is not a single-worker compile, but it does not
establish continuous saturation or explain every serial preparation phase.

Replacing the attached loading window exposed a cancellation bug. Programmatic
SIGTERM was interpreted by SDL as a user close, which requested backend
cancellation. The worker stopped after 55,558 published outcomes: 1,440 graphics,
3,263 compute and 50,855 typed classifications. Completed products and outcomes
were retained. The old controller required supported interrupt cleanup after its
worker had stopped. Remote groups were reaped and the lease was checked free.
Programmatic UI detachment now has a separate protocol. Preparation windows again
share the game identity and its established workspace-5 silent routing.

The `140815` recovery run selected the same cached producer, compiler and work
identity. It failed before revalidating its first outcome because a newly created
eligibility receipt enlarged the product set. The compiled artifact and its
fingerprint were unchanged. Recovery now preserves every prior file checksum
and accepts only additional source-validated eligibility receipts. The failed
window was closed at Igor's request, and remote cleanup confirmed a free lease.
The `143428` attempt revalidated all 1,440 prior graphics outcomes and 340
additional eligibility receipts, then failed transporting coverage metadata.
A producer checkpoint overwrote the same coverage filename before transport
fetched the earlier bytes. Compiled artifacts were not the cause. Current
producers publish immutable content-addressed coverage snapshots. Legacy
producers require final coverage retrieval after exit. Cleanup released the lease.

That recovery's file manifests show zero changed game-image bytes. Both RomFS
files already matched on the server. The changed native-cache set contained
1,450 files totalling 18,857,761 bytes. A generic transfer label hid input
verification and did not report those known quantities. Native phase progress
now supports bytes, files and preparation jobs. The new attempt projects measured
verification counters into that interface. The measured 19 MB transfer and
destination verification took 1.20 seconds. The earlier 138.52-second interval
was verification and manifest work, not that transfer. Redundant manifest logging
and metadata work were removed. Later setup changes overlap independent local
and remote checks, discovery, producer setup and ready-node compilation.

The `152455` run restored both offline CPU producers on the same fixed 5,000-job
broker. Desktop completed 37,851 outcomes and server completed 20,000, totalling
57,851. Both producers exited zero and released the lease. The result remained
coverage-incomplete, with 1,440 retained graphics artifacts and 151 generic
graphics artifacts, not whole-title readiness. Completed products remain cached.
Shared per-machine parent slices cap aggregate compilation CPU at 75%.

Asset-derived candidates were zero because discovery failed before compiler
eligibility: 5,625 dictionary-header errors and 779 shape ownership errors left
only 15 profiles, all missing ShaderModel links. Parser repairs now recognise
the shipped reserved-zero dictionary header and valid empty vertex records,
without inventing absent types. The `155744` host and preparation build passed
in 42.56 seconds with zero warnings and unchanged compiler identity. Run
`155836` still yielded zero candidates because provider declarations remained
ambiguous. Desktop completed all 57,851 outcomes before server admitted any
work. This was not successful cooperative preparation.

The next increment preserves each provider-qualified material, groups equivalent
candidate inputs and transports only checked compiler inputs. It replaces the
206,981-file cache walk with a 58,328-file selected input union. Prepared plans
let server consume validated discovery without opening RomFS. Grouping 69,639
profiles into 373 equivalent input groups reduces 139 million repeated
source/profile pairs to 771,781 source/group links, without imposing a work quota.

The `163440` combined release gate passed in 43.58 seconds with zero warnings
and unchanged compiler identity. Actual run `163545` completed 68,757 outcomes:
58,757 on desktop and 10,000 on server. Both exited zero and released the lease.
It retained 10,916 candidate artifacts, including 47 candidate cache hits,
alongside 1,440 retained graphics artifacts and 151 generic graphics artifacts.
Candidate declarations are not selected runtime variants or installed pipelines.
Whole-title coverage remains incomplete.

Remote verification checked 58,328 inputs in 2.792 seconds using existing exact
receipts, hashing 18.6 MB of changed data. Two changed plan files totalling
52.0 MB transferred in 2.455 seconds and received destination SHA checks.
Desktop's first discovery took 66.220 seconds. Server's prepared-plan discovery
took 0.404 seconds. The complete expanded run took 10 minutes 46 seconds,
including new candidate compilation, so it is not a like-for-like timing
comparison with the previous classification-only workload. Warm local-plan
startup remains unmeasured.

The completed incomplete-coverage window incorrectly waited for user dismissal.
It was detached without cancellation after lease release. The launcher now
closes naturally on completed terminal results while preserving exit code 2
for incomplete coverage. Runs `155836` and `163545` confirmed automatic closure
with exit code 2, without cancelling completed products.

The `164847` game acceptance attempt used the rebuilt native v14 library and
desktop-only startup and live compilation. It exited before its first guest
image because startup converted temporary compiler admission pressure into
`Unsupported("compiler admission pending")`. Thirteen jobs held 13 GiB of
credits while another requested 1 GiB. This is not evidence of an OOM or failed
shader emission. The startup caller must wait or defer under the owning memory
protocol. No movie, HUD liveness, menu or forest acceptance was reached.

Future currentness checks retain verified SHA256 results behind exact file
identity, size and nanosecond modification/change times on both machines.
Changed files still receive content checks. Initial receipt population must
read previously unverified data, including the 25.6 GB game container. Shader
eligibility receipts now use a separate decoder/analysis contract rather than
the full emitter identity. Host ExeFS verification also has an unchanged-file
receipt for its five inputs, about 97 MB in total. Warm reuse benefits remain
unmeasured. The `140439` host build passed in 46.14 seconds with zero warnings,
including independent host HUD redraws and the ExeFS receipt. Actual in-game
HUD refresh and lifecycle acceptance remain pending. The `143336` combined host
and preparation build passed in 43.24 seconds with zero warnings, including
asset-derived vertex profiles, ordinary compiler candidates and producer wiring.
The compiler identity remains `33668788f4a5a6fc4a69601be63a69513101713d8f83d029d8896187c72343ee`.
Those candidates were absent from the old frozen producer. The `163545` run
above establishes their first actual generation, not selected runtime variants
or complete pipeline coverage.

## Earlier rendering evidence

FSR Quality now records reconstruction from an actual 1280x720 HDR scene to
1920x1080 across multiple frames. The original postprocessing remains intact.
A private full-resolution companion runs composite, tile processing and neural
processing before the original UI. Depth-attachment qualification and neural
coordinate-bias errors found in the game have been corrected.

PRs 100 to 103 are published on both main remotes with original commit ancestry. They add
dynamic colour-output reuse, compile-only lookahead and smaller guarded shader
emission. The combined release build passed in 46.37 seconds with zero warnings.
In `104808`, new-compiler preparation completed at 127.89 seconds, followed by
the first guest image at 139.34 seconds. Lookahead completed 31 driver predictions,
13 claimed by real consumers, with up to three predictions pending. Its 34 preview
windows took 54.10 ms in total, with a maximum of 8.51 ms. The title looked correct,
but forest loading aborted on the recurring compute read at `0x1af9c8050`, source
`73d781` at instruction `+0x740`. This was a real SIGABRT. Parallel preparation
works, but a loading-time or gameplay improvement is not established.

The `110541` run includes `454aa14d`, retaining fault-checked scalar GPU sources
across consumer retries and checking physical input-copy lineage. Its combined
release build passed in 42.71 seconds with zero warnings. Warm preparation finished
at 2.88 seconds and the first guest image appeared at 14.74 seconds. The title
rendered at about 45 FPS. Loading still failed, this time with a reported graphics
error and process exit 1, not SIGABRT. Fragment source `a58d09` read the same
unresolved address at instruction `+0x90`. The scalar fix does not yet establish
resolution of the shared resource defect. Igor also reports choppy menu
transitions. Title screenshots and average FPS do not clear that regression.
Neither run reached verified forest gameplay. Raw evidence accompanies both runs.

The `111514` run includes `93271326`, extending checked GPU scalar sources
to their exact packet CPU-acquire cut. The combined release build passed in
44.53 seconds with zero warnings. Warm preparation finished at 2.89 seconds,
the first guest image appeared at 14.34 seconds and the title ran at about 44 FPS.
The watchdog deliberately interrupted the game at 325 seconds after black loading
output persisted. Required shader and driver preparation was still progressing
in submission 27561 at draw command 55444. No executed native fault or SIGABRT
was logged. This bounded absence does not prove reliable fault resolution, and
no forest gameplay or correct FSR pixels were established.

A diagnostic trigger after input captured eight menu frames without dropped
records or missing GPU results. Their intervals were 38.93 to 60.88 ms, with
32.17 to 43.65 ms replay envelopes. WSI acquire and present calls took only
0.123 to 0.182 ms. Physical-observation-to-completion tails totalled about 3 ms
per frame, including one 6.01 ms tail. Those tails explain only part of the menu
slowdown. The capture is diagnostic, not a menu-specific execution policy.
Raw trace, logs, screenshots and GDB stacks accompany this run.

The latest `113716` run includes `21c983cf`, batching immutable fault verdicts
sharing staging storage. Its combined release build passed in 42.78 seconds with
zero warnings. Warm preparation finished at 3.30 seconds and the first guest image
appeared at 14.70 seconds. Movie delivery reached about 41 to 43 FPS on the title,
but host presentation was sparse. The menu trace recorded 39 acquire attempts
and five successful acquisitions while 39 movie pictures progressed. It reached
its two-second collection cap with five frames and 10,973 dropped records, so it
does not establish a clean pacing comparison or an improvement from batching.
The window being on a background workspace is a possible contributor, not a
demonstrated explanation of Igor's reported menu hitching.

Forest loading again remained black. The watchdog deliberately interrupted the
game at 331 seconds while required graphics compilation progressed in submission
27785 at draw command 34855. No executed native fault or SIGABRT was logged.
Forest gameplay and correct FSR pixels remain unverified. The larger raw causal
trace is retained losslessly as `frame-causal.tsv.gz` alongside the other raw
run evidence.

The `120455` run combines early source analysis, complete graphics recipe
retention, ten server workers and narrower canonical publication at revision
`7549ecc5`. The initial build caught an unsupported catalogue index operation;
the corrected combined release build passed in 42.09 seconds with zero warnings.
Warm preparation finished at 3.30 seconds and the first guest image appeared at
14.35 seconds. The title rendered correctly at about 43 FPS. Forest loading then
aborted with a real SIGABRT on the recurring compute source `73d781`, instruction
`+0x740`, reading `0x1af9c8050`. The preceding bounded absence of this fault did
not establish its resolution.

The revised trace captured eight guest frames with zero dropped records and
eight WSI acquisitions. Image preparation for repeated 15 MiB texture-owner
transitions consumed 52.7 ms across that window, including alias admission and
CPU-source refresh. This identifies a concrete shared preparation cost, not a
workspace explanation of the hitch. Early analysis was ready 118.5 to 118.8
seconds before four matching live-product requests, but its 64 unused-result
credits filled early. Readiness proves neither time saved nor adequate coverage.
The run retained 142 complete pipeline recipes with 196 valid stage-request links,
all matching normal owner installations. A subsequent startup has not yet
established that these full PSOs are prepared before consumption. No forest
gameplay, 60 FPS acceptance or correct FSR pixels were established.

The earlier `033518` run includes PR 99's bounded filesystem path reads and
`f84fea1`'s historical ownership fix, at runtime revision `e02d429`. The combined
release build passed in 40.32 seconds with zero Rust warnings. Warm preparation
finished in 3.27 seconds and the first guest image appeared at 14.32 seconds.
The title rendered correctly at about 44 FPS. After load input, output remained
black and the visual watchdog deliberately interrupted the game at 327 seconds.
Shader preparation was still progressing through draw commands in submission
28135. No native shader fault or `SIGABRT` was logged, but this bounded run does
not establish reliable fault resolution, correct FSR pixels or forest gameplay.
Raw logs, GDB stacks, screenshots and producer receipts accompany the change.

The preceding `031859` run rendered the title correctly at about 44 FPS, then aborted
during forest loading. An executed compute-shader read hit the nested-resource
guard at the same unresolved target as the earlier fragment failure, through a
different shader and queue. This was a real `SIGABRT`, not a visual-watchdog stop.
No playable forest frame or correct FSR image has been established.

The preceding `030102` attempt remained black and was deliberately interrupted
after 240 seconds without a usable scene image while cold shader work continued.
Those interruptions did not prove that compilation alone explained the black
output. Reconstruction records do not establish visual correctness or gameplay.

GitHub PRs 95 to 98 are integrated with the video and warning cleanup. The combined
release build passed in 43.79 seconds with zero Rust warnings. During the first
run with the new descriptor capacities, preparation completed in 82.23 seconds.
The existing server lease ran up to eight independent exact jobs, with successful
overlapping completions. The stack also coalesces emitter-equivalent variants and
checks required driver readiness before live resource staging. The run's later
resource fault prevents a successful loading-time or forest-FPS result.

The `021448` attempt aborted on a recurring nested resource read. Queue capture
now retains validated completed GPU payloads as well as pending writers, under
one lock so retirement cannot leave a gap. The combined release build passed in
40.77 seconds. The subsequent `022644` run exercised that checkpoint path without
a logged recurrence before its visual timeout. This does not establish reliable
fault resolution or gameplay correctness.

Proven constant leaf windows narrow captures before copying. Large immutable
captures and texture source feeds now reuse existing GPU chunks. In the saved
loading logs, sealed upload records with at least 16 staging pages fell from
1,891 records totalling 86.7 GiB in `015605` to seven totalling 0.415 GiB in
`022644`. These runs cover different work and durations. The counts establish
less large CPU staging, not a controlled FPS gain. Logical texture-feed counters
still include GPU chunk feeds and must not be described as CPU upload bytes.

Raw logs, screenshots, producer logs and frame dependency traces for these runs
are tracked under `build/diagnostics/`. The generated directory's ignore rule
does not exclude those explicitly committed evidence files.

The video cleanup removes the normal mapped-readback-to-Vec picture copy.
Completion-checked mapped leases now reach immutable picture slots directly.
The `030102` run delivered 2,048 pictures on this path without a logged lease or
decode failure. Its cumulative consumer wait stayed unchanged after picture two,
so the decoder was not observed starving the steady movie consumer. Presentation
also prepares overlays only after successful acquisition and uses resource-scoped
copy dependencies instead of global overlay barriers. Title cadence remained
about 44 FPS, so these changes have not established a frame-rate gain.

The combined release build passed in 41.80 seconds with zero Rust warnings.
Obsolete reflected-replay code and orphaned metadata were removed, native audit
capture wiring was restored, and live native fault checks remain enabled. No
warning-suppression flags were used. Build failures and the final clean gate are
retained alongside the game evidence.

The `223446` eight-frame intro trace contains 23.74 to 45.59 ms present intervals
and 11 to 15 ms CPU replay envelopes. Queue gaps include periods before a replay
job or packet is ready; GPU queue envelopes are not measurements of GPU busy
time. The 505 GPU-operation samples over 60 seconds are sparse, not per-frame
operation totals. Neither low utilisation nor their summed duration identifies
the whole frame bottleneck.

Dirty-sector uploads initially increased preparation overhead through copy-region
fragmentation. Limiting each original page interval to one edge-trimmed upload
returned eight-frame preparation time from 53.0 to 31.5 ms, near the earlier
28.8 ms observation. This is not a controlled FPS comparison.

The integrated GitHub PRs 87 to 92 address stage preparation, clipped source
proofs, readback staging, independent command recording, pure register replay,
copy-supplied body inputs and duplicate COW faults. Native scalar/vector bit
transfers are also implemented. The combined local release build passed in
40.43 seconds, followed by a full 551-source native/baseline rebuild retaining
the complete previous native inventory. The formerly rejected hot bitstream
entry and its two neighbouring entries are now in the native library. The
subsequent `001039` run rendered the title correctly at about 44 FPS, then
stopped at the same missing scene-to-canvas consumer before gameplay.

Across the saved first-minute intro windows, source uploads fell from
6,553,778,838 bytes in 81,591 uploads to 146,698,720 bytes in 495 uploads.
Readback bytes were essentially unchanged. Eight-frame preparation time fell
from 31.5 to 20.3 ms, but overall frame intervals remained broadly similar.
These observations establish less repeated work, not a controlled FPS gain.

GitHub PRs 93 and 94 now add earlier scheduling attention for committed event
releases, prompt bodyless completion, interval-based page planning and retained
read-only operand admission. The combined release build passed in 40.04 seconds.
This batch is included in the subsequent title and forest-loading attempts.
Its compiler identity is
`e4b206bb83185576ec576bb7c4c8a4adb32b159ab538d19ba2fc8c7c672e99c1`.

The desktop has a Ryzen 7 5800X3D with 16 logical CPUs and about 32 GiB RAM.
Runs use an aggregate allowance of 12 logical CPU equivalents, not a single-core
cap. Replay, completion and guest threads have been observed on different cores.
Low aggregate CPU and GPU utilisation does not identify the frame-critical wait.

## Tested revisions

| Run ID | Runtime revision | Result |
| --- | --- | --- |
| `20261114T234223.353976Z-load` | `7685f2c` with private v12 guest inputs | Full release, generation and native rebuild passed. Correct title rendering at about 42 FPS. Captured 1280x720 HDR/depth/camera during forest loading, then process exit 1: no proven scene-to-canvas consumer. No FSR reconstruction or gameplay. |
| `20261114T223446.973550Z-load` | `88bbaee46a61ebaf3c5ec01e5b0e62d2f8909a6f` | Release build passed in 39.58 seconds. Warm preparation finished at 3.28 seconds; first guest present at 12.70 seconds. Inspected load menu at about 19 FPS; additional confirmation reached forest loading. Process exited with code 1 on a zero-mip depth view. No FSR reconstruction or gameplay; no OOM events. |
| `20261114T221438.901273Z-load` | `61ac152b60ca7bc4cc5241ad8c3cb4577809e6dc` | Correct title rendering at 41.5 FPS with FSR Quality selected. Forest loading began, but no gameplay or FSR reconstruction appeared. Deliberate budget `SIGINT` at 380 seconds while required shader work was still progressing. |
| `20261114T205159.675995Z-load` | `7035c6b538a45de747e057bde181b7dbbdbdd30f` | Correct 1920x1080 title rendering at about 40 to 42 FPS, with manual fullscreen confirmation. Deliberate budget `SIGINT` at 78 seconds. No forest attempt or FSR. |
| `20261114T204421.939065Z-load` | `ddcd336147275b29667b78ed967be08d4fcb5919` | Guest output changed to 1920x1080, but sustained black output triggered stack capture at 27 seconds. Most WSI acquisitions were unavailable. Foreground state during the failure was not recorded. |
| `20261114T200549.150043Z-load` | `9ef6199c634a68ac64863c972d7923eb43cc1d70` | Correct title rendering at about 40 to 42 FPS. Deliberate budget `SIGINT` at 267 seconds after cold shader preparation and a 60-second first-present window. No game error or OOM. |
| `20261114T192436.491514Z-load` | `8bb33922df810e8afabb31b13fd9f2bb464cd115` | Correct title rendering at about 35 to 37 FPS after precise counter reads. Queue error absent before deliberate budget `SIGINT` at 48 seconds. |
| `20261114T192001.148304Z-load` | `2d01d9d` | Counter stalls disappeared and later HUD reached 36 FPS, then process exit 1 from a queue-lookahead error. No signal. |
| `20261114T183035.208053Z-load` | `426a589fe3de1c48e9ce45b96ebc6e36f2339335` | Matched intro trace verifies removal of a false page-sharing event dependency. No established steady FPS gain. Deliberate budget `SIGINT` at 48 seconds. |
| `20261114T173027.381681Z-load` | `4fb7e7ba5bcb5abb9881b56cd65795ad7aaee53e` | Integrator-requested `SIGINT` after the first-present capture. Title remained 22.4 FPS. Forest was deliberately not attempted. |
| `20261114T162257.357697Z-load` | `3e1e714b86af68f988c943928f44e9d53da317cc` | Deliberate runtime-budget `SIGINT` at 612 seconds during forest loading. Required work progressed, but no forest gameplay appeared. |
| `20261114T160032.396814Z-load` | `0c95fb166fc435be3c78b5c3d9289b945fceb89e` | Process error at 271 seconds from a different fragment source reading the same unresolved address. No signal or OOM kill. |
| `20261114T153456.024120Z-load` | `d3e0e71059217fa3ed93bc7f1d8bcf0aa6e445ee` | Real `SIGABRT` at the same fragment read during forest loading. Required driver jobs completed; no admission wait was observed. |
| `20261114T151401.369692Z-load` | `ec8d980b3b988d2ff32aaf892bc250bd590d97c9` | Required driver compilation failed memory admission after a 60-second wait. Process error, no signal or OOM kill. |
| `20261114T143306.947191Z-load` | `8d045f643dcb24778537032ee73d15185aefadc7` | Real `SIGABRT` in `guest-page-visi` during forest loading, around 740 seconds. |
| `20261114T145103.429995Z-load` | `de27fa900e7d9009e199df6ecd27543fffbcffd4` | Runner-requested `SIGINT` at 203 seconds after a visual watchdog failure. Not a game crash. |

These revisions passed the combined release build of `host` and
`prepare-shaders`. The two older runs used compiler identity
`7d9a8de6594c977932f3541e8e514b312cdb9ce4bc6bdd5b1e84d2886856a59c`.
The three runs between the two older runs and the hardware batch used
`7e148b43117ca7f343d652b5a37285c1fcf990b76891d4c901802fc998839095`
and include the runner fix `00096cb`.

### Latest run: combined CPU improvements and first FSR scene attempt

The source incorporates GitHub PRs 80 to 83, the selected changes from 85 and
86, and Origin PRs 105 to 109. Origin 107 supersedes GitHub 84. Integration
preserves synchronization order, the original CPU visibility reservations,
physical publication indices and exact-generation resource lifetimes.

The release build passed in 38.70 seconds. The full v9 native rebuild compiled
551 generated sources and retained 34,052 strong native entries. Compiler
identity is
`0ae2eb1511bdb22c3268951c13d103196a18b6bdc1627b8b63f2f22ab5c93e87`.

FSR Quality selected a 1280x720 scene and 1920x1080 output before guest startup.
The required Vulkan features were enabled. Cold shader preparation finished
at 185.4 seconds, first presentation at 194.8 seconds and nonblank movie delivery
at 203.6 seconds. The inspected title image at 238 seconds rendered correctly
with a 41.5 FPS HUD. This image does not exercise the FSR scene path.

Four confirmation presses reached the forest loading indicator at 248.1 seconds.
The first candidate HDR scene failed swizzle qualification, so no reconstruction
was recorded. Required shader work continued, including successful remote cold
compilations near shutdown. Neither fact alone establishes the cause of the
remaining black output.

The runner deliberately interrupted at 380.2 seconds because its runtime budget
expired. No OOM event or game crash was observed. Aggregate peak memory was
13,073,227,776 bytes. Forest playability and FSR visual correctness remain
unverified. Several mechanisms changed together, so this run does not isolate
their performance effects.

### Earlier run: native 1080p presentation without the legacy translator

The retired Eglantine Ampere-to-Maxwell lowering, Ryujinx translator and
`totk_xlate` service are removed. Native Ampere compilation and SPIRV-Tools
remain. The compiler identity is unchanged from the previous integrated run.
The combined release build passed in 41.50 seconds.

The v8 guest library rebuilds the continuation bridge around 554 compatible,
frozen execution objects. It exposes the generated resolution switches without
changing the CPU execution ABI. Startup now selects the five already-lifted
`oot_native1080` sites before guest execution. The actual presented crop is
1920x1080. Presentation reuses the existing linear blit with aspect fitting.

Warm preparation finished at 2.9 seconds, first presentation at 12.3 seconds
and nonblank movie delivery at 20.8 seconds. Inspected title images at 50 and
72 seconds rendered correctly at 40.8 and 41.8 FPS respectively. Igor manually
enabled fullscreen and confirmed the display looked correct. A compositor
snapshot independently records the game active on its visible workspace with
a 1920x1080 fullscreen surface. This does not validate automatic fullscreen.

The runner deliberately interrupted at 77.7 seconds because its runtime
budget expired. The generic stack-capture message is not evidence of a stall
in this run. No game error or OOM was observed. Aggregate peak memory was
5,738,311,680 bytes. Neither save selection nor forest gameplay was attempted.
FSR remains disabled because the renderer has no real scene-input consumer.

The preceding failed run displayed six of 421 attempted frames while movie
decoding continued. Its unavailable WSI acquisitions and missing foreground
evidence do not establish a rendering deadlock. The successful run also adds
immutable prologue payload sharing, so it cannot isolate the effect of focus
from that implementation change.

### Earlier run: integrated synchronisation stack reaches about 41 FPS

GitHub PRs 71 through 79, the shared recording lane (`c4fc62d`) and earlier
GPU prefix feeding (`5992add`) are integrated. Origin PR104 and its correction
confine entry-wide F32 flushing to qualified modules and retain instruction-local
handling for mixed shaders. The combined release build passed in 49.54 seconds.
The new compiler identity is
`09093c8adab010bc87a3a521b5cab42d8bb6413d541292f94c21e142bd054b3b`.
The native guest library is unchanged.

This changed-compiler run had 70 cold compute requests and 635 ready graphics
artifacts, with 432 rebuilt and 203 warm. Overall preparation finished at
193.2 seconds. The first guest image appeared at 202.2 seconds and movie delivery
began at 206.7 seconds. The actual title image at 262 seconds rendered correctly
with a 41.5 FPS HUD. Late observations were about 40 to 42 FPS, compared with
the previous bounded observations of 35 to 38 FPS. Several mechanisms changed
together, so this run cannot attribute the improvement to one PR.

The runner deliberately interrupted at 267 seconds after its 60-second
first-present allowance. No game error or OOM was observed. The aggregate slice
peaked at 5,947,928,576 bytes. Save menus and forest gameplay were not attempted.
This establishes neither 60 FPS movies nor playable forest gameplay.

The prior prefix-feed capture separately showed 3.9 to 5.1 ms of GPU execution
overlapping later CPU recording, with recording-to-GPU-finish averaging 2.15 ms
shorter. Its early eight-frame sample worsened while later HUD observations
reached 37 to 38 FPS. Preserve that distinction rather than claiming a uniform
frame-rate improvement from prefix count alone.

### Earlier run: precise counter consumption improves intro throughput

The release build passed in 45.05 seconds. Compiler identity remains
`1cb52599ac9bb31674cddecdbc6ad6bc550839ce45c35ea3a58767acc6fc1dbd`
and the native guest library remains unchanged. Warm preparation finished at
3.3 seconds and the first guest image appeared at 12.7 seconds. The title was
visually inspected at 46 seconds with correct rendering and a 35 FPS HUD.
Late observations range from about 35 to 37 FPS. The run ended with deliberate
budget `SIGINT` at 48 seconds, without the earlier queue error or a forest
attempt. Aggregate memory peaked at 5,789,233,152 bytes with zero OOM events.

The CPU producer trace established that a critical worker spent 10.67 ms
waiting but only 0.12 ms on CPU. Its wake-to-continuation delay was about
33 microseconds at the median, so millisecond scheduler wake latency did not
explain that interval. Exact address-wait indexing (`1033076`) removes whole
thread scans. Metadata and timestamp-conversion calls (`edfeabc`, corrected
by `9de3670`) avoid unrelated renderer admission, but a subsequent run still
showed a critical wait of up to 12.9 ms. Those cuts alone did not resolve pacing.

The counter-data consumer was the next real boundary. Commits `53a4897` and
`2d01d9d` retain a checked byte-range lease through an exact canonical read.
Actual overlapping producers and retained owners keep the ordinary admitted
visibility path. The change releases no PTE protection and fabricates no
completion. In the first capture, all 32 precise reads succeeded without a
fallback and the old timestamp stalls disappeared. Eight captured frame
intervals gave about 28 FPS, while later HUD observations reached 36 FPS.

That first faster run exposed `Unsupported("submission overtakes a waiting
queue")`. Batch lookahead queried a future queue head's cursor while the older
selected job was still pending. Commit `8bb3392` derives later jobs' remaining
writer intervals only at actual execution, after the earlier job completes.
The strict queue guard and first-head conflict admission remain intact. The
latest bounded run retained the counter-read gain without that error.

This is a demonstrated intro throughput improvement, not 60 FPS acceptance.
The remaining frame delay, save-menu performance and forest gameplay still
need work.

### Earlier run: false event dependency removed, steady throughput unresolved

The release build passed in 46.95 seconds. Compiler identity remains
`1cb52599ac9bb31674cddecdbc6ad6bc550839ce45c35ea3a58767acc6fc1dbd`
and the native guest library remains unchanged. Warm preparation finished at
3.3 seconds. The first guest image appeared at 12.7 seconds. The run ended with
a deliberate budget `SIGINT` at 48 seconds, without a forest attempt. Its
aggregate memory peak was 5,719,089,152 bytes with zero OOM events.

The new bounded trace (`8c44faf`) links eight real intro frames to CPU, GPU,
event and video dependencies. It established two concrete defects:

- Full-frame RGB classification of early black NV12 pictures took about 8 ms
  under the video-state lock, compared with about 0.3 ms for the actual copy.
  Commit `673127e` proves black pictures from their actual component bounds and
  shares exact chroma work for the remaining classification. It preserves the
  predicate and statistics. The follow-up capture occurred after first nonblank
  delivery, so it is not an isolated same-picture timing comparison. This work
  stops after first nonblank delivery and does not explain steady low FPS.
- Event consumers waited for unrelated later GPU work despite an already
  published event word. Commit `a8ffdca` stops reserving already-executed writes
  on continuation, but the traced wait remained. Commit `426a589` then separates
  GPU event-word observation from page-wide CPU admission. It retains exact
  producer, canonical publication, permission and fault checks. Ordinary CPU
  atomics remain unchanged.

The latest trace verifies the second cut at the actual dependency boundary.
An event was released at 18.938 ms within the capture. All three consumers
finished around 29 ms while the unrelated GPU body remained in flight. The
trace records no semantic-byte dependency but an outstanding page dependency
for those consumers. All 24 such observations across eight frames avoided the
previous replay block. This is evidence that false page-sharing serialisation
was removed, not that the GPU work was skipped or declared complete.

Eight captured frame intervals were 39.46 to 43.16 ms. Ordinary observations
remain around 22 to 23 FPS, without an established steady improvement. The
remaining CPU-feed delay is still under investigation. Removing a verified
false dependency does not establish whole-game playability.

### Earlier run: intro throughput remains below target

The release build passed in 48.58 seconds with compiler identity
`1cb52599ac9bb31674cddecdbc6ad6bc550839ce45c35ea3a58767acc6fc1dbd`.
This includes mutation-free physical-source proof sharing (`2d514f1`), scoped
publication-copy barriers (`21c03f7`), Origin PR102's guest-object hashing and
PR103's DNZ emission. The native guest library is unchanged from the hardware
batch below.

All 70 known compute requests were cold under the new compiler identity.
Graphics preparation made 635 artifacts ready, with 431 rebuilt and 204 warm.
Preparation finished at 191.2 seconds and the first guest image appeared at
201 seconds. The inspected title at 260 seconds ran at 22.4 FPS, with a reported
29.7 ms GPU span. That span alone does not separate useful GPU work, queue gaps
and dependency waits. No gameplay speedup is established by these observations.

The first-present 60-second capture retained 508 sparse GPU operation samples
and the CPU evidence. The integrator then deliberately sent `SIGINT` to the
game to investigate intro throughput instead of waiting through forest loading.
The runner labels this external signal as a crash because it did not issue the
signal itself. The private `manual-stop.json` records the actual intentional
stop. It was not a spontaneous game crash. The aggregate slice peaked at
7,233,363,968 bytes with zero OOM events. No input or forest attempt was made.

Next work targets the frame-critical dependency behind the slow intro, rather
than treating a longer loading allowance as an optimisation. Reaching the
forest and 60 FPS movies are checkpoints, not whole-game acceptance.

### Hardware batch builds, forest loading remains unverified

PRs 53 through 70 are merged. The combined release build of `host`,
`prepare-shaders` and the native compiler passed in 77 seconds. Compiler identity
was verified as
`3f355098f5708f68139c69ce21270540d01953f654818d24c9d440058ed74e0f`.
The native guest library was rebuilt without execution-object reuse. It retains
34,052 native entries, rebuilds all 551 generated sources and applies the
weak/noinline routing boundary to 140 baseline chunks.

This was a changed-compiler preparation run, not a warm-cache comparison.
All 70 known compute requests were cold. Graphics preparation made 621 artifacts
ready, with 418 rebuilt and 203 warm. Overall preparation finished at 237.5
seconds and the first guest image appeared at 247 seconds. The inspected title
screen ran at 22.5 FPS and save selection at 12.7 FPS. Neither meets the target.
Maintenance5 inline shader code and qualified preserved-F16 support were enabled
on this device. Capability activation alone does not establish a speedup.

Continue, the top Kokiri Forest save and Load were selected in the actual UI.
The loading triangle appeared at 390.3 seconds, followed by black output at
402 seconds. Exact remote CPU artifacts passed local validation and required
driver pipelines reached owner-installed `READY`. Submission progress continued
through the loading interval. No forest gameplay was observed.

The runner interrupted the game at 612 seconds because its gameplay runtime
budget expired. This was a deliberate `SIGINT`, not a game crash, visual
watchdog failure or successful exit. The captured replay stack was in texture
source and alias preparation. Late logs also show repeated immutable-upload
recordings and 262,144 read-only native image source selections. These identify
work worth tracing, not a measured bottleneck or proof of redundant execution.
The aggregate run slice peaked at 22,167,633,920 bytes, with zero OOM or OOM-kill
events. Device residency reached about 14.47 GiB near 598 seconds.

The previous coherent-resource fault did not recur before interruption. This
does not establish that its original-generation failure is fixed or that the
forest would eventually become playable.

### Previous run: retained GPU history, then a different fragment fault

Revision `0c95fb1` passed its release build and used 70 warm compute requests
and 607 warm graphics artifacts. The first guest image appeared at 13.5 seconds.
The title remained about 22.6 FPS and save selection about 13 FPS. Packet-scoped
original GPU-generation history was exercised, including immutable checked
outputs rather than current CPU authority.

The run ended at about 271 seconds with process exit 1 and no signal. The
original cause was fragment source
`f80a2ba936f9b573d2386274cae0ea5548aeca147aafd0fb0fc5b1acdfc84960`,
a four-byte read at `+0x7a0`, first address `0x1af9c8050` and 765 misses.
This differs from the older source below while retaining the same first missing
address. The aggregate slice peaked at 13,004,099,584 bytes with zero OOM events.
No forest gameplay was observed.

### Earlier run: driver completion, then the original fragment fault

The latest release build passed in 46.20 seconds. This run had 70 warm compute
requests and 603 warm graphics artifacts, with no graphics rebuilds. The first
guest image appeared at 14.3 seconds. The title remained about 23 FPS and the
save menu about 13 FPS. The loading triangle appeared at 138 seconds and black
output at 148 seconds.

Two required graphics pipelines, IDs 219364 and 221039, each used 849,015 SPIR-V
words. Driver creation succeeded in 4.98 and 4.20 seconds respectively, followed
by owner-installed `READY` results. No memory-admission wait or pressure-reclaim
event was observed, so this run does not exercise the new pressure recovery path.

The process then received `SIGABRT` in `guest-page-visi`. The original cause is
the same fragment source, `+0x90` four-byte read at `0x1af9c8050`, and 16,575
misses documented below. The run slice peaked at 15,121,223,680 bytes, with zero
OOM and OOM-kill events. No forest gameplay was observed. Compilation success
does not resolve the original-generation source-lifetime failure.

Follow-up `c965a4e` registers packet-scoped GPU-generation retention before CPU
history excludes GPU-owned intervals. Fault-checked producer publication can
supply immutable bytes to that original packet after producer retirement and
later CPU writes. This history is distinct from canonical CPU holes and current
RAM; mapping, native generation, copy lineage and publication checks still
apply. Existing CPU COW already preserves included CPU-owned ranges and was not
changed. Its combined build passed and the subsequent runs exercised retained
history, but neither established forest gameplay or resolved all source faults.

### Sweep preparation and the earlier admission failure

The sweep revision includes PRs 43 through 52. The release build passed in
51.61 seconds. At the preparation checkpoint, 12 local compiler children were
active with no credit waiters. Process inspection confirmed optimiser processes
using roughly a logical core each. Graphics preparation completed 596 requests:
393 rebuilt and 203 warm. Two jobs exhausted their smaller first-attempt budget
and succeeded through the existing larger bounded retry. Graphics preparation
took 140.7 seconds and overall preparation took 183.3 seconds. These changed
workloads and cache states do not form an isolated performance comparison.

The first guest image appeared at 196 seconds. The inspected title was about
23 FPS and the save menu about 13 FPS. After Load, the triangle appeared at
322 seconds and black output at 334 seconds. A live exact CPU compilation
completed remotely and passed local artifact validation. This is compilation
progress, not forest acceptance.

The run then ended with a required driver pipeline admission failure:

```text
vk: native compilation memory admission failed:
compiler admission unavailable cancelled=false available=1792606208
reserved=0 requested=147788544 active=0 exclusive=false ordered=true wait=true
worker=0 job=2 id=244252 spirv_words=315155 elapsed_ms=60032 success=false
queue 0x134133020, submit 23361, command 697 (DRAW_MESH): Renderer(Memory)
```

The admission implementation still had an active-job-free 60-second terminal
wait limit. Its sampled available memory was below the system reserve, even
though the pending request was about 141 MiB and no compiler credits remained
reserved. The run slice peaked at 12,833,984,512 bytes, below its 22,655,455,232-byte
high limit and 25,172,729,856-byte maximum. OOM and OOM-kill counters stayed zero.
The source of the host headroom constraint and safe reclamation are unresolved.
Do not treat the run's post-exit memory usage as its peak.

This is a different terminal boundary from the older fragment fault. It does
not establish that the missing original-generation authority was fixed. Forest
gameplay remains unverified. The smaller admission classes and opt-in ledger
index have not established a gameplay FPS gain.

Follow-up commits `a75204c`, `00dc3d5` and `5b6581a` distinguish pending memory
admission from terminal failure and remove the arbitrary 60-second deadline.
They release an unissued draw's per-attempt host-shadow protection, retain its
independent native-image continuation pins, and let parked replay reclaim
eligible host shadows after real completion. Nonterminal pressure attention is
separate from result readiness. One logical admission request retains its
reclamation state across polls. Their combined release build passed and the
latest run completed required driver creation, but did not exercise admission
pressure. Pressure recovery remains unverified and forest loading still fails.

### Real forest-loading crash

In the first run, preparation finished at 457 seconds and the first guest image
was presented at 467 seconds. Continue, the top Kokiri Forest save and Load were
selected. A loading triangle appeared at 624 seconds, followed by black output
at 634 seconds. Required shader work and queue progress continued before the
crash. The run slice recorded zero OOM and OOM-kill events.

The decisive original-cause excerpt is:

```text
executed native Ampere access has no coherent resource:
stage=Fragment
source=a58d09e2a2321f3eec03ba4f64b4aaf751be0060971903d91fd9c68125cef5a1
misses=16575 first_address=0x1af9c8050 native_site=+0x90 access=0x1 bytes=4
command outputs/completion not published
```

This failure also occurred before the latest optimisation batch. Do not interpret
those optimisations as a fix for it.

The bounded source trace distinguishes guard coverage from pointer authority:

- The root table at `0x1af9b6540`, size `0x40`, is covered by a final mapped span.
  That does not establish valid original-generation scalar bytes.
- An earlier admitted eight-byte readback at `0x1af9b6550` belongs to submission
  24471. The failing path is submission 24565. Reusing the earlier command's
  scalar is not justified by equal addresses or backing identity.
- The failing path rejects scalar words at offsets `0x0`, `0x8`, `0x10`,
  `0x18` and `0x20` of that table. Each has eight bytes of uncovered GPU-owned
  source. The original CPU-source status is `NativeWrite`, not a mapping or
  canonical-version mismatch.
- Immutable queued CPU data, retained historical checkpoints and checked
  command-local GPU readback are already attempted. No sound owning fix was
  established by this trace alone. Current RAM or a mapped guard span cannot
  substitute for the missing original generation.

### Warm-cache run and watchdog defect

The second run had 70 warm compute requests and 594 warm graphics artifacts,
with zero graphics rebuilds. Preparation took about 1.1 seconds and the first
guest image appeared at 13.5 seconds. This is not evidence that smaller compiler
budgets improved cold compilation throughput.

After Load, the triangle appeared at 134 seconds and black output at 144 seconds.
The runner advertised a 240-second interactive transition allowance but reverted
to its 60-second startup allowance after the triangle disappeared and no tracked
compile was active at that sample. It interrupted the game at 203 seconds while
queue work was still progressing. Commit `00096cb` retains the existing
240-second transition allowance after the indicator clears. It does not fix
rendering or establish that the game would have reached the forest.

## Server exact-worker sizing

The follow-up `20261115-worker-sizing-10-16` comparison explicitly tried 16
workers rather than extrapolating from eight and ten. Both batches used the
same 20 real captured requests, frozen producer, device facts and optimizer
policy, with separate empty outputs and the shared 75% CPU quota. All 40 products
passed ordinary Rust validation and matched across batches. The experimental
transport worker limit was lifted without changing CPU quota or memory admission;
it was reverted after the comparison (`c0a49264`, reverted by `82634218`).

Ten workers completed in 5033.329 ms (3.974 jobs/s); the 16-worker request
completed in 4945.394 ms (4.044 jobs/s), a 1.78% throughput difference in this
single pair. Samples observed at most 10 and 13 compiler processes respectively,
not 16. The latter had up to three memory-credit waiters, with a 1908 ms maximum
admission wait, versus 2.884 ms for ten. Cgroup memory peaks were 4,536,918,016
and 5,529,436,160 bytes; the shared parent reported zero OOM and OOM-kill events
afterwards. This small single-pair difference does not justify promoting the
higher bound, and is not evidence about the separate offline stream worker
implementation or gameplay. Raw results, resource samples, quota and worker
logs are retained in `build/diagnostics/20261115-worker-sizing-10-16`.

The `20261115-worker-sizing` CPU-only comparison used tools at `f41fbe1a`,
the committed `21c983cf` producer and compiler identity
`c2afff9b1b76bd1d1daab7d60b825f95590453b71f0409bb4d3bddf25e543b63`.
Both sides compiled the same 20 captured requests from `104808`, with unchanged
source, optimisation and device specialisations, into separate empty private
output stores. All 40 cold compiles passed SPIR-V and Rust artifact validation.
The complete artifact hashes matched. The durable cache was not cleared.

On the server's 14 logical CPUs with a shared 1050% CPU quota, raising the exact
worker ceiling from eight to ten produced eight and ten simultaneously running,
memory-admitted compiler processes respectively. Batch time fell from 5648.511
to 5039.004 ms, increasing throughput from 3.541 to 3.969 jobs per second.
The longest individual compile increased from 1891 to 2298 ms. No credit waiters
were sampled; maximum admission times were 1.062 and 0.995 ms. Aggregate slice
memory peaks were 4,509,913,088 and 3,910,615,040 bytes. These include kernel
accounted cache and are not process RSS or proof of reduced compiler memory.

The single pair used 14.581 seconds including artifact validation, then exited
successfully. This is offline server CPU evidence only. The server-connected
game route has since been removed: `run-game.py` runs startup and every live
cold compile on the desktop, strips remote transport variables and no longer
accepts `--shader-server`. Explicit server precompilation uses
`prepare-shaders-offline.py`, which must exit and release its lease before the
separate game launch. The `124642` game run exercised the local phase split.
The ten-worker exact transport remains a CPU-only captured benchmark mechanism,
clipped to the quota and subject to whole-job memory admission.
These timings are not a recommendation for desktop Vulkan
workers, improved required-job latency, loading duration or gameplay FPS.
Raw worker logs, quota records, resource samples and results accompany the capture.

## Changes already integrated

PRs 35 through 42 are merged. Their source-analysis, immutable-product sharing,
packet-closure indexing, compiler reply draining and required-compute parking
changes are present. Do not recreate parallel mechanisms for those boundaries.

Subsequent local changes include scheduler priority batching and live-thread
indexing (`c999671`), Vulkan view-owner and retirement indexes (`4c417a6`), packet
root-recipe sharing and single-pass shadow reclamation (`650541c`), supervised
preparation progress and terminal-failure propagation (`53c9508`), and shared CFG
proofs and barrier sites (`074cf55`, `8d045f6`).

The later build includes smaller enforced initial compiler budgets with the
original larger allocation-failure retry ceiling (`e877919`) and exact recording
membership for the opt-in BDA ledger (`de27fa9`). The warm-cache run did not
exercise cold-job concurrency. The latest run did exercise 12 concurrent local
compiler children and successful bounded retries.

PRs 43 through 52 are merged in order at `ec8d980`. They cover permission runs,
original-generation proof construction and batched COW, indexed CPU aliases,
persistent range-version trees, batched queued-source work, immutable Vulkan
capability caches, consumer-owned descriptor leases, one optimiser/validator
transaction, batched preparation credits and streaming exact identities. The
original-generation and live-resource validity boundaries remain required.

## Evidence-sharing boundary

Keep this file current when accepted evidence changes. Include the tested
revision, compiler identity, warm/cold distinction, actual termination cause and
short decisive excerpts. Separate observed behaviour from proposed mechanisms.
Keep unresolved failures visible when reporting local successes.

Publish relevant, reasonably sized raw logs, GDB diagnostics, screenshots,
metadata, producer logs and traces alongside the changes. Stage exact evidence
paths under the ignored `build/` directory and retain each run's `.keep`. This
summary supplements those files rather than replacing them with excerpts.

Keep game inputs, generated guest code, saves, package files, private patch
manifests, binary caches and large binary artefacts private. Repository access
does not authorise changing its visibility.

## Parallel runtime and native-coverage candidates, 2026-11-15

Four independent crate changes based on `699055a` allow shared filesystem reads,
sort each condvar broadcast once and retain donor membership, compile ordered
atomics and TLS directly through Cranelift, and reuse immutable Vulkan descriptor
plans and bound heaps. The combined release build of host, prepare-shaders and
native-object passed on igor-server with zero Rust warnings. The baseline native
compiler also built successfully. Raw build logs, commands, source hashes and
aggregate coverage are in `build/diagnostics/20261115T145738Z-playability`.

A bounded comparison scanned 286,338 original game spans and selected 64 complete
regions containing the newly supported encodings. The candidate compiled 18
regions, containing 1,370 instructions, that the baseline rejected. Their ELF
objects, function symbols and entry reports matched. This targeted selection does
not estimate whole-game coverage. Its zero admitted baseline regions also make
zero regressions uninformative about existing selections. The emitted game code
was not executed, and no FPS or loading-time improvement is established.

The desktop integration at `b7c91397` passed the combined host and prepare-shaders
release build in 47.65 seconds with zero warnings. Shader compiler identity
remains `33668788f4a5a6fc4a69601be63a69513101713d8f83d029d8896187c72343ee`.
The native compiler built separately in 4.30 seconds with zero warnings.

The private `native-calls-v14.so` rebuild completed with 105,375 native entries,
retaining all 104,860 previous entries. The additional 515 comprise five subsdk0
entries and 510 sdk entries. Main remains at its existing 65,536-entry budget.
All 551 generated baseline chunks were rebuilt, including the 268 chunks needing
weak/noinline routing for selected native definitions. An initial invocation used
the wrong 16,384-entry budget and failed its retention guard before compilation.
The successful invocation restored the existing 65,536 budget without dropping
entries. Safe build logs are retained under `150332`, `150417`, `150441` and
`151320` timestamped diagnostic directories.

The library was subsequently exercised in `165719` and `170555`, described above.
Actual forest gameplay remains unverified. The integrating owner retains game
acceptance.

## 2026-11-15 gameplay throughput PR server gate

PRs #108 to #111 add native leaf admission, direct leaf calls with selective
Cpu exchange, SVC return/core-retention fusion, and resident ASTC decoding
with scoped dependencies. The four crate-local PRs share frozen canonical
base `d9bd122e`. Their combined igor-server release build passed in 113.196
seconds with zero warnings. The C bridge compiled with production flags and
`-Wall -Wextra -Werror`. This did not execute a mixed guest library or the GPU.

One bounded comparison against original v14 inputs preserved all 105,375
native entries in the same order and found 21,752 eligible direct leaf call
sites. Its 71 whole original regions produced matching strong exports and
57 guarded direct calls in candidate objects. The comparison took 1.122
seconds including scope startup. Static coverage is not a dynamic hit rate
or a speed measurement. Private inputs and address-bearing outputs remain
private. Raw build logs, commands, source hashes and aggregate results are in
`build/diagnostics/20261115T1748Z-gameplay-throughput`.

Runtime PR #108 precedes lifter PR #109. Activation requires rebuilding and
relinking the native guest library with the new compiler while retaining the
v14 entry inventory. A host rebuild alone does not activate that path.
Combined game acceptance remains with the integrating owner. No candidate
FPS gain, 60 FPS or playable forest result is established by this gate.

## Cranelift upgrade and closed native call chains, 2026-11-15

`f4cb3a86` updates all five optional Cranelift dependencies from 0.136.5 to
stable 0.137.1. Its isolated server release build passed in 38.93 seconds.
Guest-memory alias analysis remains disabled to preserve mutable cross-core
polling, so upstream alias-analysis improvements are not an active gain here.
The shader compiler and its identity inputs are unchanged.

`927ec046` adapts Echora's return-only transitive effect summaries to closed,
acyclic native call graphs. Every nested call retains admission. Stack-owned
ancestor snapshots publish held Cpu fields before a failed nested admission
enters ordinary dispatch, then force complete ancestor reloads. `65cfb49c`
reuses one snapshot slot per frame. The frozen compiler's release build passed
in 2.96 seconds with zero warnings.

One bounded server comparison against the v15 compiler revalidated all 105,375
retained v14 entries. The unchanged inventory contains 2,481 newly summarised
nonleaf entries and 4,208 eligible direct call sites to them. Both compilers
produced matching strong entry sets for 72 whole original regions containing
6,708 instructions. Candidate objects contain 49 new transitive summary call
sites alongside the same 46 direct leaf sites. The comparison took 1.199
seconds. These counts do not establish dynamic hits or speedup.

Raw build logs, compiler hashes, the exact comparison command and aggregate
results are in `build/diagnostics/20261115T180838Z-native-dag`. Original inputs,
objects and address-bearing outputs remain private. The compiler binary
was used for the fresh private v16 guest-library build described above. The
immutable v15 library does not contain these changes. The bounded v16 movie
execution is described above.
