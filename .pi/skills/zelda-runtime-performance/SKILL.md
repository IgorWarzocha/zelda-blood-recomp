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
  The replay HUD sums elapsed command replay slices between presents. It
  includes stalls inside a slice and excludes time parked between slices.
  Neither the HUD nor nested replay spans measure CPU busy time.
- Join frame, enqueue, native submit and physical completion timestamps. A GPU
  gap before enqueue belongs to its producer chain. An already-queued gap needs
  replay attribution. Completion waiting is not completion-thread CPU work.
- Compare a faster implementation at the boundary it changed. Check whether
  our run spends time there, and whether its renderer executes comparable
  work. Extract the useful ownership or scheduling mechanism even when the
  reported speedup does not transfer. For example, replacing a slow guest
  memory import is separate from avoiding host-side address resolution.
- Use `tools/profile_causal.py` for synchronised CPU/causal captures. Its official
  perf control acknowledgement precedes the causal trigger. Verify actual sample
  overlap and lost-event counts before joining tickets to stacks. Parent tool
  round trips and manually relayed paths previously missed the entire window.
- When memcpy or Vec cloning is hot, identify what is moving. Match the exact
  ELF and libc, prove return-slot locations from disassembly and inspect DWARF
  type sizes. Do not scan arbitrary stack words or trust nearest-symbol labels.
  A rare enum variant inflated every ordinary admission result to almost 58 KiB.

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

## Integrate and measure

Inspect the combined diff and dependencies, not just PR descriptions. Confirm
the merged runtime tree matches the measured candidate. Rebuild the host and
query the actual shader compiler identity. Shader-source changes require their
normal new cache identity; lifter changes additionally require fresh guest code.

Run `python3 tools/compare_replay.py BASE_RUN CANDIDATE_RUN` for completed
replay captures. It joins displayed intervals, replay wall time and official
replay-thread CPU samples, and brackets the dark-to-light transition from
recorded window samples. Use `--preview IMAGE` only when the scene needs inspection.

Separate diagnostic captures from normal runs. Compare actual displays in
matched scenes. If presentation is interrupted, use only the shared initial
displayed intervals and label the result as a prefix comparison. Do not assign
a combined gain to one patch. Intro throughput does not accept forest
rendering, input, audio or pacing.

Keep receipts with the run, not in a growing root narrative. Worked examples are
in `analysis/2026-11-15-gpu-feed/reports/`: `memcpy-representation-findings.json`,
`representation-size-comparison.json`, `candidate-215959-critical-path.json`
and `final-normal-key-findings.json`. Historical findings guide mechanisms,
never substitute for measurements of the current executable.
