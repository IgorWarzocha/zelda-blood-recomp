---
name: zelda-runtime-performance
description: "Read before investigating Zelda runtime performance or integrating performance PRs."
---

Compare contrasting real phases, such as movie playback and gameplay, to find
which producers, dependencies and repeated work distinguish a slow display.
Use `tools/AGENTS.md` for execution and capture boundaries. Load an applicable
machine-routing skill before offloading builds or accessing another machine.

## Work towards the forest target

Until a usable, recognisable forest sustains 60 FPS, treat the implementation
as disposable. Keep demonstrated work removal and architecture improvements
through flat or slightly slower individual runs, including 3.5 to 3.4 FPS.
Immediate FPS improvement is not required to retain each useful change.
Measure accumulated results and report removed work separately from achieved
FPS. Preserve real execution, faults and completion; record local visual defects
and keep progressing. Reverse or redesign an invalid saving, unusable output
or persistent obstruction. Do not preserve an obstructive design merely because
its current low-FPS benchmark is marginally better.

## Make resident memory useful

Treat useful GPU memory execution and displayed FPS as equally important
parallel objectives. When the target is missed while VRAM is occupied and
automatic memory activity remains low, follow the actual resident data through
placement, layout, copies, dependencies and issued consumers. Replace the
ownership and submission boundaries that prevent sustained device work.
Measure actual traffic and completed work alongside clocks and activity,
separately from allocated capacity. Keep source-supported memory-path
improvements through flat or slightly slower local frame results.

## Keep independent work moving

Treat the frame as a presentation and measurement boundary. Determine execution
readiness from actual operation, resource and version dependencies. Keep CPU
preparation ahead of device execution within bounded lifetimes. Let completed
ordered prefixes leave preparation while later jobs continue, and let the
submission owner batch work that is already available. An unfinished unrelated
job or arbitrary group size must not hold earlier ready products. Avoid creating
a CPU/GPU handshake for each object. Preserve command order, real observation
dependencies, first-fault precedence and storage retirement.

## Challenge self-imposed capacity

Separate queue and buffer upper bounds from publication thresholds and real
resource dependencies. Audit occupancy, backpressure, eviction and the invariant
each limit protects. Increase related host-policy capacities as one coherent
pass when they constrain useful overlap or retained reuse. Keep early ready work
publishable without filling the enlarged queue. Size preparation credits,
retained products and downstream issue capacity together, respecting actual
memory budgets, guest ordering and physical retirement.

Preserve predicate decisions and resource admission across transport fragments.
A smaller published prefix must not create a new host observation, release or
submission for each piece. Retain the governing producer and generation proof
until a real mutation invalidates it. Distinguish a capacity stall from an
artificial one-operation preparation window or a semantic cut before choosing
the change.

## Work at subsystem scope

Use the existing real captures to choose the parent execution model that must
change. Name which representation, owner or dependency makes the repeated work
necessary, then replace that boundary through its final consumer. A group of
cheaper helpers under unchanged ownership is still a local optimisation pass.
Delegate the producer, compiler and physical consumer of the chosen replacement
as one implementation. Remove the superseded producers and consumers together.
Preserve useful native replay, shared components, exact effects and completion
leases. Count any copies, scans or device work displaced into the new owner.
Source and ownership evidence can justify the complete class without profiling
each member. Validate the assembled candidate with one matched forest run.
Split a run only for a material design uncertainty or an observed regression.

When an assembled batch fails, identify the exact failing operation and establish which changed path it executed before expanding diagnostics around a suspected mechanism. Use a bounded real-input comparison of coherent ownership classes when existing evidence cannot distinguish them. A zero diagnostic count excludes a route only after source selection, propagation and completion reporting are verified. Keep this regression isolation separate from per-edit performance benchmarking.

## Find the actual cost

Compare the complete path for the same useful game work. Preserve query and
predicate cohorts, compact immutable effect products and physical reuse when
replacing their surrounding machinery. A shared executor is useful for a real
batch; a singleton reset can use the original native fill. Resident indirect
arguments do not require generated commands: retain ordinary indirect commands
when their encoded operands are stable, and use DGC where changing operands
justify its publication and preprocessing. Changing wrapper identity alone must
not invalidate a live physical product. Charge cold proof construction and
retained storage, then check warm matching, misses, driver calls and device work.
Source or MIR size alone cannot establish a performance improvement.

- Keep capture-only census and reporting costs separate from the normal runtime.
  Read allocation budgets from the maintained owner ledger, not a recursive
  census on the realization actor. Budget ownership is not total residency.
- Use official `perf` CPU samples before attributing high process CPU to native
  guest execution. Attribute each thread by its actual role and direct instruction
  owner. Numeric guest-N threads, guest-page-mate publication workers and
  guest-page-visi visibility workers share a name prefix but perform different
  work. Keep translated instructions, runtime helpers, page service and waits
  separate. Source-analysis workers previously dominated aggregate CPU.
  The NVN HUD uses the latest observed physical queue timeline point. This is
  a lower bound without extra polling, not GPU time or instantaneous backlog.
- When displays are late despite low utilisation, follow one late frame. The HUD
  reports process CPU as a share of all logical CPUs. Estimate GPU engine activity
  from the same DRM client's engine-time delta divided by elapsed time between
  window samples. Neither number identifies what held up that frame.
- Join enqueue, device start, completion and the next submission. In a gap,
  follow the missing producer through guest wakes and per-thread CPU samples.
  During device execution, use GPU timestamps to locate the costly batch, then
  Radeon GPU Profiler event and instruction timing to identify the dispatch
  and its work. Compare equivalent dispatches after a shader change. Fewer
  host commands alone say nothing about device time.
- Compare a faster implementation at the boundary it changed. Check whether
  our run spends time there, and whether its renderer executes comparable
  work. Extract the useful ownership or scheduling mechanism even when the
  reported speedup does not transfer. For example, replacing a slow guest
  memory import is separate from avoiding host-side address resolution.
- Use `tools/profile_causal.py` for synchronised CPU/causal captures. Its official
  perf control acknowledgement precedes the causal trigger. Verify actual sample
  overlap and lost-event counts before joining tickets to stacks. Parent tool
  round trips and manually relayed paths previously missed the entire window.
- If a driver or libc leaf hides its caller, resolve the direct IP against the
  captured loaded ELF identity before attributing that cost to a particular
  owner. Unresolved attribution does not block independently justified changes
  to the established architecture or waste class. Check exported
  callchains and the installed perf unwinder support before collecting again.
  Preserve decoder failures such as overlapping-module errors with the capture;
  empty chains do not prove stack truncation, and a resolved leaf does not prove
  its caller. A separate live-map receipt repairs direct-IP attribution without
  repairing perf's internal module state. Bounded Load captures attach at the
  sampling edge and retain ping/enable acknowledgements before the causal trigger.
  Sampling-edge attachment can preserve named threads while overlapping-module
  errors and empty caller chains remain. Select a compiled-in offline backend
  with `--perf-decoder` and `--perf-unwind-style` before expanding stack capture.
  Keep the live host ELF snapshot and verify recovered caller return PCs against
  it. Stack exports omit inline names because some inline resolvers still read
  the current path for an archived binary. Resolve finer locations explicitly
  from the matching ELF. User-mode CPU excludes kernel execution, so wall minus
  user CPU is an unaccounted budget, not a proven wait.
  When generic instantiations share an instruction address, the printed type
  name does not identify the caller's owner. For unresolved copies, match the
  exact ELF and libc, prove return slots from disassembly and check DWARF type
  sizes, not nearby symbols or arbitrary stack words.

- Reidentify the late signal's producer after changing a dependency. If metadata
  waits disappear, measure the queue worker's predecessor CPU and the suffix
  after preparation completes. Do not keep optimising the former guest producer
  merely because the logical event word is unchanged.
- Use `present.counter` endpoints for normal displayed throughput outside a
  detailed trace. They copy the existing genuine-present sequence and original
  completion time. Report no-event tails separately for stalled intervals.
  Identical probe flags do not imply identical coverage after command grouping.
  Count eligible and instrumented bodies, preserving whole-program timing as
  distinct from isolated operation time.

## Change the owning path

- Separate more unique guest commands from amplification per command and
  waits between commands. Choose an architecture that can remove the dominant
  cost: retain command products through replay, change where a resource becomes
  ready, or replace an unnecessary CPU dependency with device ordering.
  Follow the change from producer through the actual draw or present. A
  cheaper helper or lower counter does not by itself shorten this chain.
- Retain validated shader input owners by their checked source identity at the
  admitting artifact root. Reuse those inputs across specialization requests,
  giving borrowers fresh private analysis cells. This removes repeated source
  rehydration without claiming that background validation determined frame time.
  Keep first ingestion and genuinely new identities at the original boundary.
- Narrow compiler-proven access windows before expensive admission, then coalesce
  exact compatible unions. Preserve permission, logical generation, physical
  identity, affine offsets and every hole. Smaller bindings alone can increase
  overlapping admission work. Binding-byte sums are not transfer measurements.
- Replace exhaustive scalar enumeration only with a conservative total bound
  whose extrema are both reached by exact evaluations. Unsupported interiors or
  unresolved bounds keep exhaustive evaluation. Corner samples alone are guesses.
- Keep dirty history, writable PTE state, CPU authority, GPU lineage and physical
  completion distinct. A cheaper lookup or shared payload supplies none of the
  other proofs. Preserve fault and publication checks through every fast path.
- Keep admitted immutable descriptor directories paged under their original
  owner. A later mutation changes the affected pages without copying whole
  wrapper or overlap trees. Retain a native catalogue's resource-free scalar
  input identity with the product and charge shared storage once. These owners
  permit structural reuse, while current-book eligibility and changed resource
  identities retain their independent qualification.

## Current boundaries to resolve

Use these findings to choose the next decisive check. Recheck the current source
and latest accepted capture before implementing. Remove or rephrase an item
when its mechanism is resolved. Keep run numbers and raw receipts with captures.

- **Cold first-use pipeline waits.** Historical compute and graphics inventory
  belongs to the explicit offline profile owner. Keep ordinary bootstrap free
  of inventory discovery. The cold intro joined the selected cache-only miss to
  the shared driver's real call and ordered consumer. A separate entered
  compute call took about 13.6 s. Distinguish first discovery, admission wait
  and time inside the actual driver before changing the cohort. Move proven
  early work off the display path without restoring whole-history launch work.
  Preserve exact artifact and layout identity, first faults and entered
  driver lifetimes. Use separately owned caches and bounded original records.

- **Work before packet jobs.** Count draw-site revisits across rebuilt command
  lists, not sealed-list address matches. Separate repeated executable shape
  from unchanged material, embedded words and physical ranges. Forest can
  revisit the recorder site while nearly every complete packet changes. Retain
  the original structural program and qualify current sparse operands and
  producer receipts; do not retain old complete packets on that evidence.
  Attribute ordered stage capture, selection, mapping and reporting separately
  from actual packet-job CPU. Close this item when the serial phase loses the
  demonstrated work, not when more worker threads appear.
- **Retained plan and material working set.** Identify the live owner and exact
  identity used by the current execution path before following historical recipe
  counters. Original command sites, stage templates, material selections and
  native binding products have different reuse and invalidation scopes. Measure
  equivalent returns, pressure evictions and unique physical backing, then enlarge
  related retention or remove redundant qualification across those owners.
  Amortise weak-index cleanup as retention grows. Preserve each current pointer,
  descriptor and mapping owner, reopening only the dependency that changed.
  A zero refusal count does not exclude FIFO or pressure eviction.
- **Issue-side predecessor work.** Once compatible prefixes share issue and
  sparse interval publication retains untouched holes, measure the remaining
  alias service and receipt waits separately. Fewer node updates can leave the
  releasing signal just as late. Join exact event values to the physical
  producer, attribute its remaining callers, and close this item when that
  producer reaches its signal sooner with visibility and write history intact.
- **Remaining frame dependencies.** Preparation lends already admitted shared
  GPU-only surfaces under the original mapping and external-initializer epochs.
  Each exact full native view now lends its original live View, effect products
  and heap singleton through the Surface owner. Ordered alias and byte authority
  remain separate. Recheck actual cold-owner coverage and downstream plan rebuilds
  before treating image acquisition as a remaining bottleneck. When
  preparation finishes earlier but full frames remain flat, join the initial
  admission and final releasing signal to their current producers. Preserve
  exact ticket and event identities; a nearby preparation end is only a temporal
  bound until its dependency is established.
- **Negotiated recorder coverage.** The integer-only recorder entry uses the
  sealed registry's original names and callback identities. Cold ABI negotiation
  and admitted slots do not establish execution. Require actual completed setters
  and decline deltas inside the same displayed interval, then compare ordinary
  callback and floating-environment work. Classify missing current owners,
  deferred operands, copy-on-write sharing and exhausted capacity separately.
  Retain exact recorder incarnation, live scheduling horizon and completed-call
  checkpoint semantics. A fallback must occur before effects, and a completed
  mutation cannot be replayed after a checkpoint. Retain the prior normal guest
  artifact until the candidate has executed in the real game.
- **GPU descriptor ownership.** Original sampler arrays and direct view/sampler
  owners now lend completed immutable native tables through material selection
  and execution. Sparse sampled selections retain their separate original
  scalar owner's ordinal nomination and current selected-cell qualification.
  Measure remaining mixed-supplier composition and selected-row construction,
  retained metadata and actual successful loans. Do not rebuild unchanged dense
  arrays merely because an image combination creates a new material wrapper.
- **Query report amplification.** Bounded ReportBatch chunks now process ordered
  timestamp conversion, precise-count reductions, resets and count writes at
  the original observation/completion cuts. Compare and gate cuts use exact
  physical overlap. If completion dominates, inspect the work inside its
  cohorts: disjoint reset phases can resolve without inter-phase memory
  barriers, but live SUM, aliasing and fused compares keep their ordered path.
  Distinguish admitted parallel lanes, query-copy calls, actual rendering
  breaks and GPU time. Match the actual resolve cohort, output counts and
  query values before comparing issued copies. If an older receipt lacks
  copy kinds, subtract precise-count values from its total WAIT copies to
  bound timestamp copies from below. Do not sweep unavailable slots into
  copies or move a promised writer past completion.
- **Native rendering coverage.** Audit issued recipes and exact shader products
  against the actual device, including render/upscale extents, compression,
  shading-rate output values and arithmetic precision. Keep the requested
  anisotropy quality policy. Scalar vertex outputs with a proven constant value
  now carry their selector under the original StageLink. Unknown outputs retain
  dynamic handling. Join the resulting native rates to issued draws and actual
  palette occupancy before attributing pixel savings. Declared alternatives
  alone cannot establish dynamic output or executed shading density. Read
  graphics/memory clocks and power during the same display interval. Keep
  raw memory-state, hwmon and firmware current/average clock fields distinct.
  For an authorised bounded stock-policy comparison, retain the original mode,
  cap and workload profile, restore them, and state every clock/gating domain
  changed. Give each mode its own native query budget and join completed display
  intervals, exact programme signatures, engine-counter deltas and submission
  gaps. Faster device envelopes can leave command supply late; use that result
  to choose the producer/consumer handoff to remove. Aggregate activity and
  program envelopes do not establish shader occupancy or the cost of one helper
  inside a mixed program.
- **Attachment and query execution.** Canonical image effects now retain a
  whole-rendering-scope STORE/NONE policy. An unwritten aspect keeps LOAD and its
  real attachment reads; a later writer ends that scope before it executes.
  Bounded query-bearing diagnostics replace one physical body using its original
  query leases and completion owners. Select the actual costly operation class,
  and distinguish output resolution, dependencies, draw actions and final tail.
  Endpoint marks perturb scheduling. A previous sample of different bodies does
  not supply before-change per-operation timing.
- **Executed shader path.** Capture executable statistics at the actual NVN
  device-pipeline create, selected by the original bounded recipe identities.
  A legacy compiler hook may never observe current pipelines. Join captured
  runtime pipeline ID and stage artifacts to completed timed operations before
  attributing register pressure or generated-code size. Zero scratch bytes do
  not rule out scalar-register spills into vector-register lanes. Static native
  instruction counts remain distinct from dynamically executed instructions.
  Join the exact optimized product to the issued operation and follow the guard
  edge that selects its normal arm. A large
  dispatcher may be a complete cold fallback placed first by the optimizer.
  If the reached path genuinely falls back, recover the unsupported general
  control-flow class while preserving token, barrier, memory and fault behavior.
  Otherwise inspect repeated helpers and input qualification on the selected
  path. An immutable extent proof may serve reached literal loads, while dynamic
  offsets and failed guards retain their original checks. Static calls, switches
  and instruction counts do not establish hardware execution cost.
- **Remaining scalar queries.** First-root plans and immutable continuation
  prefixes are retained by their original source owners. Attribute remaining
  structural planning separately from fresh value evaluation before extending
  reuse. Preserve reached-node order, callback order, word IDs and budgets.
  Never pre-activate an unseen root or cache changing pointer/resource values
  merely to enlarge a hit rate.
- **Yielding guest workers.** Successful integer-only lease services still
  consume CPU while waiting for a late producer. Keep busy waiting distinct
  from required per-frame guest computation. Preserve the exact live eligibility
  predicate, peer-driven horizon, virtual-core and priority rules. First
  cumulative reports can include loading history, so use subsequent deltas to
  establish continuing use inside a selected gameplay window.

## Integrate and measure

Use existing captures and scoped Rust builds as changes arrive. Agent delivery
does not trigger a benchmark. Integrate compatible changes and benchmark the
assembled series once, against a retained baseline. Fold smaller changes into
that gate. Use a separate game run only for a correctness blocker or a concrete
regression the last batch exposed.

Inspect the combined diff and dependencies, not just PR descriptions. Confirm
the merged runtime tree matches the measured candidate. Rebuild the host when
its current binary differs and query the actual shader compiler identity.
Shader-source changes require their normal new cache identity. The on-disk
native shader cache is disposable: an optimization that changes the compiled
artifact or its stored shape rebuilds those shaders instead of preserving the
old product. Lifter changes need a freshly emitted guest product for the
assembled batch, not each commit.

Run `python3 tools/compare_replay.py BASE_RUN CANDIDATE_RUN` for completed
replay captures. It joins displayed intervals, replay wall time and official
replay-thread CPU samples, and brackets the dark-to-light transition from
recorded window samples. Use `--preview IMAGE` only when the scene needs inspection.

For unattended comparisons, run both sides with `tools/run-game.py performance
--private-display`. Gamescope presents the game on the real GPU without taking
the desktop workspace. Three automatic A presses are the default; use
`--movie-only` for an input-free intro or a separately controlled input route.
Compare matched guest presents, not compositor redraws.
An inactive desktop workspace can throttle presents while movie delivery continues.
Use the physical display for scanout pacing and input-to-screen acceptance.
If either run is interrupted, compare only the shared prefix.

Measure intro throughput uncapped. Surplus above 60 buys headroom for a later
60 FPS cap. Check slow intervals as well as the peak. Once the movie route
works, prioritise loading and observing the world over tuning the intro in
isolation. A loading indicator does not establish gameplay. Verify forest
rendering, input, audio and pacing there.

Keep receipts with the run, not in a growing root narrative. Worked examples are
in `analysis/2026-11-15-gpu-feed/reports/`: `memcpy-representation-findings.json`,
`representation-size-comparison.json`, `candidate-215959-critical-path.json`
and `final-normal-key-findings.json`. Historical findings guide mechanisms,
never substitute for measurements of the current executable.
