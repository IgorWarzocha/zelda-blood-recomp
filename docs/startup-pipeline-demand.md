# First-needed native pipelines and offline history

Ordinary renderer bootstrap binds the current source store, native device cache,
offline target receipt and live compilation owners. It does not enumerate
retained compute or graphics inventories. Actual admitted draws and dispatches
own the executable products they need.

Prior requests are prepared only through the explicit offline operation.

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
| Ordered issue | Native recording moves its original pending compute and graphics pipelines into `Source`. `Program::prepared` observes them in original order. The actual issue head promotes its existing job and publishes earlier ready work before parking. |

The shared [driver owner](../host/src/graphics/pipeline_work.rs) uses one bounded worker cohort and physical memory admission for both pipeline classes. Requests already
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

Detached sources can seal immutable metadata while the driver is still preparing
an executable. They retain the exact pipeline owners, captured admission failure
and original mapping witnesses. The issue consumer checks pipeline verdicts
first, then deferred admission and cold mapping liveness, then metadata and upload
results. A stopped preparation queue cannot publish its failure ahead of a cold
pipeline. Optional predicate probes carry no driver demand and retain their
original fallback.

The producer's successful ready fact remains on the source. Warm standalone
scene/window sources still encode on their preparation worker. Unresolved sources
remain unencoded; ordered linking admits their original standalone encoding only
after readiness. Earlier warm draws keep the existing cold-draw split. Pool
retirement reads the source's original operands during metadata preparation and
its published projection afterward. There is no host Pending recording state
machine, separate pipeline point or second Recording lifetime walker.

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
