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

The ordinary artifact-flight owner still drains accepted source work and reaps
its optimizer children on teardown. Historical preparation retains its scoped
workers, cancellation token, compiler-child process ownership and real admission
permits. Completed artifacts remain reusable when a later job is cancelled.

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
window uses the actual desktop device. Closing it or requesting cancellation
drains accepted work before the profile is released.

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

## Validation boundary

The frozen functional source `7dc5d1625f487038e9064628a679d99caa28f6b3`
passed the isolated release host check on actual Cargo and rustc 1.100.0.
Cargo and the resource wrapper both exited 0. The check took 9.625 seconds with
12 jobs and a private target. The exact worktree host, nvn, vk and platform
artifacts all reported `fresh=false`. All 8,522 tracked source hashes stayed
unchanged.

The [bounded check receipt](../build/diagnostics/20261124-startup-demand/check.json)
records `cpu.max = 120000 10000` for the owned slice and shared envelope.
Peak memory was 1,313,574,912 bytes with no high/max/OOM events or swap.
The owned slice retired inactive and empty. Rust 1.100 formatting, Python source
parsing and `git diff --check` also passed. No synthetic workload or cache
clearing was used.

Original-game and offline-command acceptance remain with the integration
coordinator. Compilation does not establish those runtime routes.

The decisive original checks are:

1. Run ordinary demand against the existing warm profile. Confirm no retained
   inventory enumeration on launch, successful exact cache-only installation,
   recognisable Forest output and clean host/compiler teardown.
2. Run the actual game with a separately owned source/device/Mesa cache namespace.
   Preserve the user's caches. Establish a genuinely cold required compute
   request, its failed cache-only probe, admitted driver call, published product
   and original ordered consumer. A compile-only replay cannot establish that
   live path.
3. Exercise the offline command on checked original retained records and their
   referenced sources. Distinguish the selected inventory from whole-title
   coverage. Preserve complete/incomplete/cancelled results and profile ownership.

The bounded whole trace admits `nvn_compute_pso` alongside
`nvn_graphics_pso`, including original request identity, cache probe, issue
promotion, admission and publication. Respect capture activation boundaries:
a late trace cannot reconstruct an earlier first-use request.

The implementation removes the full-history dependency in source. It does not
yet establish a startup speedup, frame-time improvement or completion of the
broader pipeline-preparation and 60 FPS goals.
