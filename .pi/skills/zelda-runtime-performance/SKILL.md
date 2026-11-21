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
  Validate recovered callers in that same real capture rather than assuming the
  attachment change fixes an unwinder error. For unresolved copies, match the
  exact ELF and libc, prove return slots from disassembly and check DWARF type
  sizes, not nearby symbols or arbitrary stack words.

## Change the owning path

- Separate more unique guest commands from amplification per command and
  waits between commands. Choose an architecture that can remove the dominant
  cost: retain command products through replay, change where a resource becomes
  ready, or replace an unnecessary CPU dependency with device ordering.
  Follow the change from producer through the actual draw or present. A
  cheaper helper or lower counter does not by itself shorten this chain.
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

## Resolve the remaining architectural boundaries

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
  changing key projection. Misses alone do not prove reusable products. Preserve
  pointer, descriptor and mapping qualification at every actual use.
- **Physical recording too early.** Many logical programs can reach ordered
  issue already encoded, leaving few available for grouping. Retain source and
  owners to that cut and preserve each source occurrence's timestamp allocation.
  Require lower physical-program count and recording cost per completed frame,
  with the same observation, fault and completion behaviour.
- **Yielding guest workers.** Repeated successful scheduler lease calls can
  consume CPU while waiting for a late producer. Preserve the exact live
  eligibility predicate, peer-driven horizon, virtual-core and priority rules.
  Narrow callback state exchange only for the proven service path, preserving
  the full fallback. Check native artifact provenance and real scheduling
  behaviour before treating a source change as accepted.
- **New mappings during preparation.** Positive mapping witnesses alone do not
  protect an admitted view's holes when a later pool fills them. Lend the
  original immutable mapping rows and distinguish the captured absence from a
  currently reusable vacancy proof. Verify that new pool publication overlaps
  preparation without changing old operands or retiring their physical owners.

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
