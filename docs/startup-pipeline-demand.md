# First-needed native pipelines and offline history

Ordinary renderer bootstrap binds the current source store, native device cache,
offline target receipt and live compilation owners. It does not enumerate
retained compute or graphics inventories. Actual admitted draws and dispatches
own the executable products they need.

The complete historical producers remain available through an explicit offline
operation. This changes the owner of historical preparation, not its eligibility
rules or the persisted shader and device-cache formats. No historical jobs run
beside gameplay.

## Original workload and the dependency removed

The accepted original Forest capture
`20261124T041052.942048Z-performance` used source
`5fe3ec9ab0b78031792601ad1e2dc80ebc940ae0`.
Its preserved `game.err` and `checkpoints.jsonl` establish:

| Owner or milestone | Original observed work |
| --- | ---: |
| Retained compute | 261 records, 248 selected variants, all 248 compiled and installed |
| Compute preparation | 170,227 ms |
| Retained graphics | 40,550 records, 6,821 created PSOs |
| Graphics preparation | 525,338 ms |
| Complete historical preparation | 698.0245 s from game start |
| First genuine present | 706.831 s from game start |

The same log contains 116 positive startup compute-PSO consumption records and
live graphics cache-only installations. These establish real demand through the
existing owners. They do not establish that every other historical variant was
unused, or attribute the combined run time to one change.

The old `State::open_renderer` waited for both complete inventories before guest
execution. The new
[bootstrap owner](../host/src/graphics/bootstrap.rs) initializes the current
target and live owners. The existing first-needed paths select actual
source, device and layout facts. Neither an arbitrary prewarm quota nor a
predicted future draw decides which products are required.

The [bounded baseline receipt](../build/diagnostics/20261124-startup-demand/baseline.json)
records the source identities, original log hashes and counts. No historical
graphics-request-directory census was performed. The raster parameter pass
retains its separate [original grouping evidence](graphics-raster-parameter-ownership.md).

## Exact live ownership

| Boundary | Owner and authority |
| --- | --- |
| Ordered stage capture | `StageTemplate::executable` derives current source, material declarations, readonly policy and enabled device capabilities. Mutable input and capture faults keep their original order. |
| Native shader emission | `Compilation::request` journals the exact request and joins the original canonical `ExecutableRequest` flight. The bounded artifact workers own emission and its optimizer children. |
| Stage readiness | `StagePackets` retains the original invocation and flight. It waits without a procedure, material, cache or device guard, observes the ordered capture verdict, then admits native packet work. |
| Live layout | `Pending::resolve` qualifies the actual checked artifact against the current device and constructs the exact current layout. Artifact identity does not grant resource authority. |
| Compute PSO | The existing `StableCache` still keys the artifact fingerprint and exact layout. It retains one deferred `Pipeline` with the original artifact-backed `ComputeJob`. Eviction releases only cache ownership, not an admitted job or recording. |
| Graphics PSO | The existing graphics key, retained slot and complete observation remain authoritative. The original deferred graphics job retains its stages, fixed state and exact layout. |
| Native driver admission | One shared `DriverWork` owner serves both classes. A cache-only miss keeps the exact job and enters the existing physical driver-credit queue. It cannot compile inline. |
| Ordered issue | Native recording retains pending compute and graphics pipelines. `blocking_pipeline` observes them in original order. The actual issue head promotes its existing job and publishes earlier ready work before parking. |

The shared [driver owner](../host/src/graphics/pipeline_work.rs) keeps the
previous graphics cohort ceiling, capped by available parallelism. Compute does
not create a second cohort or bypass physical memory admission. Requests already
accepted by ordered preparation are independent of historical inventory.

[Native deferred compute creation](../nvn/src/pipeline/compute_job.rs) retains the
original artifact words, current specialization constants, subgroup flags,
fingerprint and descriptor layout through the real driver call. It publishes
exactly one executable or error into the same pending `Pipeline`. Cache-only
creation uses the existing compile-required result and retains the job on a miss.

## Faults, cancellation and lifetime

Capture verdicts remain ahead of packet faults. Current descriptors, mappings,
arguments, source qualification and native layout validation keep their original
owners. A later pending pipeline verdict cannot overtake an earlier unresolved
pipeline in the original recording. No guest operation or completed mutation is
replayed to resume a compiler wait.

Dropping an uncompleted compute or graphics job publishes a terminal cancellation
verdict. The driver feeder withdraws its own unadmitted requests on shutdown and
wakes both queue and memory-credit waiters. Workers finish admitted driver calls
before their owner joins them. A failed worker spawn closes the owned channel
before joining already started lanes. No queue/device owner is retained across
a driver wait or compiler join.

At game shutdown, guest workers retire first. Preparation stops polling its
continuations while the issuer exits with its original pipeline and recording
owners intact. Preparation then cancels unissued tails. Published prefixes and
earlier faults retain their verdicts. No unissued reservation end, fence or
present is completed.

The live artifact owner drops queued flights and interrupts active optimizers
through their exact process identity. The original worker reaps the child and
joins its pipes. The shared driver owner withdraws pending admissions. Entered
Vulkan calls retain their permits until they return. Physical submission
resources and publication services survive the worker join. Historical
preparation keeps separate cancellation and admission owners. Completed
artifacts remain reusable after cancellation.

## Explicit offline preparation

Use the supported wrapper from the matching committed worktree with a matching
prebuilt host:

```text
hc run --bg --name zelda-pipeline-prep -- python3 tools/prepare-pipelines-offline.py \
  --profile PROFILE --host MATCHING_HOST \
  --expected-compiler-id COMPILER_ID --out NEW_RUN
```

The wrapper enters the existing aggregate CPU and memory envelope. It verifies
the host compiler identity, retains the exact process identity, records the
original summaries and checks that the binary stayed unchanged. The native
window uses the actual desktop device. Read `COMPILER_ID` from
`MATCHING_HOST --compiler-id` and use a new output directory. Close the
preparation window or create `NEW_RUN/cancel` to request cancellation. Wait
for the command to exit and read `NEW_RUN/result.json` before starting
the game on that profile.

The host command is `host --prepare-pipelines PROFILE`. Both that command and
ordinary gameplay hold the same exclusive profile lease until their owners
retire. The offline command invokes both original retained-inventory producers,
with current-device projection, native stage qualification, live layout and
driver cache admission. It does not start guest execution.

Exit 0 means all eligible retained requests completed. Exit 2 means the producers
finished with missing, unsupported, failed or pressure-deferred work. Legacy
graphics records rejected as incompatible remain counted exclusions. Exit 1
means failure or cancellation. An empty inventory can complete, but it does
not establish whole-title shader or gameplay coverage.

The CPU-only `prepare-shaders-offline.py` remains the broader archive/source
producer. It does not create device PSOs. Neither offline command grants live
descriptor, mapping, argument or completion authority.

## Real-game qualification

The [runtime receipt](../build/diagnostics/20261124-startup-demand/runtime.json)
records the exact Cargo and rustc 1.100.0 release build and bounded counts. All
game legs used the receipt-verified Rust-native guest and FSR Quality in
private Gamescope on the desktop GPU. No historical inventory ran at launch.
Each host and compositor exited 0 without host escalation.

| Leg | Bootstrap | First guest present | Observed result |
| --- | ---: | ---: | --- |
| Existing warm profile | 1.68 s | 10.08 s | At least 64 compute and 512 graphics cache-only installs. The sampled intro interval averaged 73.16 guest presents per second. Recognisable Kokiri Forest averaged 2.48 in the sampled interval after visual confirmation. |
| Separate cold device caches | 1.68 s | 13.29 s | The selected compute PSO missed the cache-only probe. The shared driver cohort created it in 89.4 ms, published it and released its ordered consumer. |
| Stop during cold work | 1.28 s | 13.28 s | Cancelled one active preparation head and one queued successor. The worker reaped one interrupted optimizer and joined its pipes. Preparation drained in 2.691 s after guest main returned. |

The 30-second cold trace recorded 11 compute cache-only misses, 10 entered
compute driver calls and nine publications. The selected compute used a
retained typed artifact, so its miss establishes cold device compilation for
that artifact. Other cold requests still held up display. The present counter
stayed at 273 until it progressed at the next sampled endpoint 26.74 s later.
The first nonblank movie source arrived at 44.71 s. Neither cold leg attempted
Forest. The warm Forest replay did not reproduce an earlier unattributed
AMDGPU reset.

The offline command completed and retired its scope with one selected original
compute request and one graphics record. It installed the cached compute
artifact and restored the graphics PSO. Earlier runs of the same offline path
also observed exit 2 for a missing original input, exit 1 for cancellation
during an owned compiler child, and lease rejection before device
initialisation when gameplay already owned the profile.

The historical baseline and warm run differ in source and initial cache state.
Their milestones show the removed startup dependency without establishing a
controlled speedup ratio. Cold first-use stalls, stage libraries, input and
audio fidelity, and playable 60 FPS Forest remain open.
