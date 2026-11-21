---
name: zelda-runtime-performance
description: "Read before investigating Zelda runtime performance or integrating performance PRs."
---

Compare contrasting real phases, such as movie playback and gameplay, to find
which producers, dependencies and repeated work distinguish a slow display.
Use `tools/AGENTS.md` for execution and capture boundaries. Load an applicable
machine-routing skill before offloading builds or accessing another machine.

## Find the actual cost

- Use official `perf` CPU samples before attributing high process CPU to native
  guest execution. Source-analysis workers previously dominated that aggregate.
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
  captured loaded ELF identity before choosing an optimisation. Check exported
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

## Current boundaries to resolve

Use these findings to choose the next decisive check. Recheck the current source
and latest accepted capture before implementing. Remove or rephrase an item
when its mechanism is resolved. Keep run numbers and raw receipts with captures.

- **Work before packet jobs.** Parallel native packet jobs exist, but their CPU
  can cover only a small part of ordered stage preparation. Attribute capture,
  material selection, descriptor construction and reporting outside those jobs.
  Retain exact unchanged products or expose genuinely independent owned work.
  Close this item when the serial phase loses the demonstrated work, not when
  more worker threads appear.
- **Recipe working set.** Small per-source and per-stage recipe limits can evict
  products rapidly while uniform-buffer addresses change. Measure equivalent
  key returns and retained physical backing before choosing a larger budget or
  changing key projection. Enable `ZELDA_RECIPE_REUSE_HISTORY=1` only for that
  bounded diagnostic, record its own cost, then disable it for ordinary causal
  runs. Misses alone do not prove reusable products. Preserve each admitted
  pointer, descriptor and mapping owner, reopening only a dependency that changed.
- **Issue-side predecessor work.** Once compatible prefixes share issue and
  sparse interval publication retains untouched holes, measure the remaining
  alias service and receipt waits separately. Fewer node updates can leave the
  releasing signal just as late. Join exact event values to the physical
  producer, attribute its remaining callers, and close this item when that
  producer reaches its signal sooner with visibility and write history intact.
- **Recording before admission.** Separate previous-display to first accepted
  submission from admission to preparation start. Independent SDK command
  buffers need independent mutable recorder owners. Keep registry publication
  short, retain exact incarnations and seal immutable summaries under the buffer
  owner. Measure registry, same-buffer and native-device contention separately.
  A counter for native buffer locking does not measure the outer device gate.
  Close this item when required recording reaches admission sooner, preserving
  guest order, handle retirement and native command-pool synchronization.
- **Directory snapshots.** An admitted immutable directory can make the next
  mutation clone complete wrapper and overlap trees. Attribute both construction
  and eventual drop, then use shared changed pages or another persistent ordered
  representation. Preserve exact selection and incarnation rules. Count actual
  copied index entries, pages and rows within the display interval, not only
  whole-run power-of-two reports. Close the local copy issue when unchanged
  structure stays shared; measure its critical-path contribution separately.
- **Native catalogue lifetime.** A weak product index cannot hit if its scalar
  input identity dies before the native product. Keep the resource-free input
  owner with the product, with one shared metadata charge. Measure absent,
  unpublished, expired and unequal candidates before changing resource retention.
  Close this item when surviving exact products actually replace construction.
  Current-book admission and changed view identities retain their own checks.
- **Executed shader fallback.** Inspect the exact optimized products of costly
  dispatches before copying an optimizer pass. A broad dispatcher can arise from
  an ordinary loop-exit epilogue or terminal branch the planner cannot express.
  Recover that general control-flow class while preserving token, barrier,
  memory and fault behavior. Validate exact inputs and emitted identities, then
  compare executed operation costs. Switch count alone is not execution cost.
- **Later scalar queries.** A first-root activation cache can hit while later
  queries repeatedly rebuild private graph growth and root-window plans. Match
  that cost to actual callers. Retain only a proven immutable plan and preserve
  fresh consumed values, reached-node order, callback order and word IDs. Never
  pre-activate unseen roots merely to enlarge a cache. Close this item when those
  later-query costs disappear without changing pointer or resource admission.
- **Yielding guest workers.** Successful integer-only lease services still
  consume CPU while waiting for a late producer. Keep busy waiting distinct
  from required per-frame guest computation. Preserve the exact live eligibility
  predicate, peer-driven horizon, virtual-core and priority rules. First
  cumulative reports can include loading history, so use subsequent deltas to
  establish continuing use inside a selected gameplay window.

## Integrate and measure

Inspect the combined diff and dependencies, not just PR descriptions. Confirm
the merged runtime tree matches the measured candidate. Rebuild the host and
query the actual shader compiler identity. Shader-source changes require their
normal new cache identity; lifter changes additionally require fresh guest code.

Run `python3 tools/compare_replay.py BASE_RUN CANDIDATE_RUN` for completed
replay captures. It joins displayed intervals, replay wall time and official
replay-thread CPU samples, and brackets the dark-to-light transition from
recorded window samples. Use `--preview IMAGE` only when the scene needs inspection.

For unattended comparisons, run both sides with `tools/run-game.py performance
--private-display`. Gamescope presents the game on the real GPU without taking
the desktop workspace. Compare matched guest presents, not compositor redraws.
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
