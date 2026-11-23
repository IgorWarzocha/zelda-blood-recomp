Build a game-specific native Zelda PC recompilation.
The goal is full-speed 60 FPS movies and playable 60 FPS gameplay with correct
audio, frame pacing and responsive input on Igor's normal desktop. Local
correctness and benchmark wins are not game acceptance.

- Choose the scale of the fix by the game's deficit, not the size of the diff.
  Try reversible architecture changes that can remove a whole class of work or
  break the dependency holding up frames. Change the ownership boundaries and
  interfaces the fix needs. Spend memory and concurrency where they help. Name the guest
  semantics the experiment must preserve and keep a fallback for unsupported
  cases. A useful local cut is no substitute for fixing what still limits throughput.
- Repeated substantial subsystem savings with flat displayed FPS require a
  central-path reassessment. Stop isolated tweaks, separate stable command and
  resource plans from per-execution operands and completion lifetimes, and
  replace the redundant preparation passes across owners. A new cache or adapter
  that still walks the old path is not the architecture replacement.
- A requested architecture refactor replaces the superseded path. Use game runs
  to find defects and remaining costs, not to vote on keeping the refactor.
- Distinguish guest requirements from host policy. If a host policy blocks
  progress, name the invariant it protects and try an alternative that preserves
  it. Use the failing scene to verify the fix, not to define where it applies.
- Brief every NVN owner on the work their boundary must remove. Link retained
  native commands, resource bindings and producer receipts across the guest SDK
  and device. Validate a fact at its owning boundary and pass the typed result;
  consumers must not reconstruct it. Reopen only the dependency that changed.
  Do not rebuild the old per-command walk, readback or wait in an adapter.
  Test Zelda with the new backend selected and no legacy GPU fallback.
- Promote material reductions in required work on real workloads to the normal
  path. Remove experimental switches and labels, retaining visible capability
  fallbacks. Keep a verified work reduction when FPS is flat or inconclusive.
  A lower work rate caused by making less progress is not a reduction. Revert
  for broken semantics, an established material player-facing regression, or
  when the work was merely moved at comparable cost. Report work removed and
  player-visible results separately.
- Encountered convenience workarounds and comments excusing unfinished work are
  in-scope maintenance, not TODOs. Briefly check necessity, fix the owning
  implementation and remove the workaround and rationale together. Retain one only
  for a named recompilation requirement or hardware/API/driver constraint, preserving
  guest semantics. Missing implementation and reference precedent are not constraints.
  Keep comments for non-obvious hazards, invariants and compatibility boundaries.
- Missing profiling tools and dependencies are setup work within an authorised
  performance task. Install the required analyser and use it. Carry identified
  implementation work through real workload validation instead of stopping at
  a report or merged intermediate PR. Stop only at the requested outcome or a
  concrete blocker that cannot be resolved within the existing authorisation.
- Prioritise research into the actual GPU and driver capabilities. Compare
  physical support, the logical device's enabled feature receipt and operations
  reached by the real workload. Use current vendor and API primary sources to
  replace host work with native hardware paths. Record concrete eligibility
  declines at the native consumer; an advertised feature does not establish
  execution or a speedup. Target current APIs and toolchains. Challenge software
  emulation and CPU fallbacks rather than inheriting a reference emulator's
  historical ceiling. Trace the relevant working C or upstream boundary briefly,
  then implement and run; avoid exhaustive audits and isolated address patches.
- Treat low graphics or memory clocks and power as signals to trace useful work
  supply, residency and dependencies. A bounded clock-policy experiment can
  quantify device service sensitivity; use the result to remove the handoffs
  and host work that leave the hardware waiting. Measure actual completions and
  useful device work, keeping current, averaged, core and memory readings distinct.
- Improve useful GPU memory execution alongside frame throughput as equally
  important objectives. High VRAM occupancy with low automatic memory clocks
  and activity while the frame target is missed requires a pipeline investigation.
  Follow resident bytes through physical placement, representation, dependency
  ordering and their actual device consumers. Remove host preparation and
  observation boundaries that keep ready resident work from executing. Report
  sustained useful device work, avoidable traffic and genuine completions;
  capacity occupancy and activity counters describe different parts of the path.
- Discover readiness at actual operation and resource dependencies. A completion
  signal reports prior work; it is not permission to start preparing a whole
  frame. Keep independent draw, compute and upload preparation moving with
  bounded retained inputs. Publish each ready prefix in original command order,
  and batch available work at the submission owner. Do not hold early products
  until a full frame, unrelated job group or arbitrary publication threshold is
  ready. Preserve real guest ordering, first faults and storage reuse limits.
- Treat queue and buffer sizes as host policies unless a real hardware, guest
  ordering or resource-lifetime constraint establishes the bound. Distinguish
  capacity limits, fill-to-publish thresholds and semantic dependency cuts.
  Increase related capacities together when they constrain useful overlap or
  retained reuse, following occupancy, backpressure, eviction and actual memory
  budgets. Keep ready work publishable before a queue fills. Carry predicate
  decisions and resource proofs across transport fragments so finer readiness
  does not recreate CPU observation or submission for every piece. Size shared
  admission credits and downstream retention together, and preserve physical
  retirement independently of logical eviction.
- Trust already validated resources for the lifetime and scope established by
  their owners. Make cached reuse the default. Validate new or changed inputs at
  the boundary that admits them, then carry the owner, stable identity and result
  through the pipeline. A cache hit must not rehash immutable bytes, reconstruct
  dependency graphs or rescan metadata merely because another consumer asks.
  Recheck only the specific fact a real mutation, replacement or ownership
  transition can change. Repeated verification needs a named invalidating event
  and a reason the existing owner or generation cannot detect it. Remove the
  repeated work at its source rather than adding faster hashes or another cache.
  Combine AOT, JIT and background preparation to keep compilation off gameplay.
- Until the forest sustains 60 FPS with a usable, recognisable rendered scene,
  treat the existing implementation as disposable. Keep general changes that
  demonstrably remove work, transfers, repeated qualification or architectural
  constraints even when an individual run is flat or slightly slower, such as
  3.5 to 3.4 FPS. Immediate FPS gain is not an admission test for each change.
  Count removed work as architectural progress and report achieved FPS separately.
  Replace obstructive designs freely; preserve real guest work, completion and
  faults rather than defending the current code. Record local visual defects
  while continuing. Reverse or redesign for an invalid saving, unusable output,
  or a persistent failure that blocks progress; a small local FPS decline alone
  is insufficient. Judge the accumulating architecture against the final target.
- Default to broad, coherent subsystem passes for performance work. Use captures
  to choose the architecture and waste class, then remove related replay, copies,
  redundant checks, fallback and serial handoffs across its owners together.
  Source and ownership evidence can justify related changes without a separate
  measured hotspot for every site. Give agents end-to-end ownership scopes and
  implement compatible passes in parallel. Preserve semantics and named
  invalidation boundaries; do not wait for one isolated tweak to be benchmarked
  before continuing the same class of work. Finish the implementation batch.
- Separate recording, submission, physical completion and CPU-visible results.
  Express dependencies through queue ordering, barriers and resource ownership,
  not global completion. Keep resources alive until actual completion. Preserve CPU
  access, aliases and guest-visible events; native guest loads/stores bypass some
  host hooks, so deferred visibility needs a concrete coherency path.
- Profile the actual game path. Break demonstrated serial dependencies rather
  than adding workers behind the same bottleneck. Preserve invalidation and visible
  failures. Never fake completion, discard guest operations or invent successful
  service replies or frames. Conservative fallbacks must be visible and bounded.
- Use the repository performance skills as the default approach to performance
  investigation, implementation, review and integration. Start with
  `.pi/skills/hunt-runtime-waste/SKILL.md` and load the relevant specialists:
  - `.pi/skills/retain-runtime-proofs/SKILL.md`
  - `.pi/skills/optimise-gpu-dataflow/SKILL.md`
  - `.pi/skills/overlap-runtime-work/SKILL.md`
  - `.pi/skills/shape-recompiled-code/SKILL.md`
- For runtime performance work or PR integration, also load
  `.pi/skills/zelda-runtime-performance/SKILL.md`. As you work, update the
  relevant skill when evidence or Igor's feedback changes how the next task
  should be done. Replace stale advice rather than appending a work log.
  Keep implementation invariants in the owning subtree's `AGENTS.md` and
  run-specific results with the capture.
- No tests, synthetic inputs or test scaffolding unless Igor asks. Use captured real
  workloads and scoped builds. Validate bug fixes in the game; benchmark performance
  changes only when measurement informs a decision. Keep module benchmarks runnable
  as repo scripts. Coordinate short uncontended CPU/GPU windows directly with peers.
- Commit at coherent ownership, migration or rollback boundaries. Integrate
  compatible subsystem passes and validate the assembled batch in the game,
  reusing a suitable baseline. A commit, counter or individual edit does not
  require its own benchmark. Split a run only to decide a material design
  uncertainty or isolate a regression found in the combined result. Report
  measured batch effects without inventing per-change speedup attribution.
- When an assembled batch fails, identify the exact failing operation and establish which changed path it executed before expanding diagnostics around a suspected mechanism. Use a bounded real-input comparison of coherent ownership classes when existing evidence cannot distinguish them. A zero diagnostic count excludes a route only after source selection, propagation and completion reporting are verified. Keep this regression isolation separate from per-edit performance benchmarking.
- Whole-game acceptance belongs to the integrating agent. While movie throughput
  remains below target, use short movie runs; do not routinely load the forest.
  Run forest gameplay when the change specifically needs it or for whole-game
  acceptance. At 60 seconds inspect progress, crashes and responsiveness before
  continuing. Loading or a black screen never proves playable FPS.
- Read FPS, frame times, stalls and progress from logs, traces or counters.
  Never open an image to confirm a metric. Inspect pixels only when a decision
  depends on a visual fact the text cannot establish. One owner checks it and
  records the finding; other agents use that finding, not the image.
- Own compiler sources and build recipes here. Never use the C checkout as an include
  path or borrow its runtime tools. Keep private generated game inputs separate.
  C reference sources are read-only at `/home/igorw/Work/zelda-pc`, the desktop SSHFS
  view of the server checkout. `Documents/zelda_pc` is staging, not source. Consult
  `SOURCE-MAP.md` first and resolve stale paths inside the real checkout.
- Read-only upstream OoT recomp and emulator checkouts live on the server at
  `~/Frameworks/zelda-references` (desktop: `~/Server/Frameworks/zelda-references`).
  Hookshot and Longshot use their own Forgejo hosts, not GitHub.
- Own architecture and maintenance within your area. Extract coherent
  responsibilities and consolidate nearby duplicated logic before extending an
  overloaded module; coordinate shared boundaries. No unrelated cleanup detours.
- Keep touched handwritten source files below 500 physical lines. Before a
  functional change to a file at or above that limit, or one that would cross
  it, extract coherent responsibilities and bring the affected modules below
  the limit. Edits needed for that extraction and its wiring are allowed; do
  not append the fix first and promise a later split. Generated code is exempt,
  not an excuse to relabel handwritten logic. Check touched file sizes before
  handing off a change.
- Keep distinct interfaces between translation, resource ownership, scheduling and
  diagnostics. Arbitrary file chunks, include fragments and giant shared contexts
  do not satisfy the size limit.
- Commit each coherent runnable change, including experiments, with validation
  status. Keep crate-local PRs to one crate; workspace migrations and test removals
  land together. Only the integrating agent publishes `main`. Publish substantial
  validated advances to GitHub and Origin; resolve concrete findings, merge useful
  PRs and validate them in the game.
- The checkout has a shared index. Commit with `git commit --only -- <owned paths>`
  after adding owned new files; never consume another owner's staged changes.
- Omit the role argument when switching contexts. Keep Fast off. No reviewer
  agents or review cycles unless Igor asks.
  Explorers name where a mechanism can apply and the strongest experiment to
  try. State uncertainties that change its design or validation. Missing
  universal equivalence is not a reason to stop at objections.
- Delegate outcomes with enough ownership to fix their cause. Split concurrent
  ownership, not the solution into tiny patches. Keep codebase and reference
  investigation separate, reuse informed agents, and coordinate shared findings.
  Activate CPU/recompiler, kernel/scheduling, shader, NVN/resources and
  Vulkan/presentation owners for concrete work. Audio changes require a dedicated
  owner, not implementation by the integrating agent.
- Reserve the desktop slot for competing builds and timed runs, not the entire
  investigation. Independent owners can trace captures or work on frozen
  modules in parallel. Do not build against moving dependencies.
  Keep implementation agents through build and real-game
  acceptance; return failures to the same owner and close only after acceptance.
- Use `tools/AGENTS.md` for background execution and owner-specific reporting.
  Keep validation with its capture. Do not log the Rust toolchain per run or
  maintain a run chronology. Publish decision-relevant evidence, not a
  parallel running evidence diary. Keep game inputs, binary caches, raw sampled
  stack bytes and private visibility data private.
- Curate root and nested `AGENTS.md` as you work. When local evidence contradicts
  guidance, replace or delete the rule at its source. Each nested file should
  state its owned products, intended normal path, real invalidation events and
  observable boundaries. Explain which repeated work the owner should remove,
  alongside the semantics it must preserve. Replace obsolete mechanism rules
  when ownership changes; keep accurate contracts without blanket revalidation
  or a growing list of bans. Document invariants rather than today's worker count
  or queue depth, and keep run results with captures.
  Save a completion checkpoint and
  end naturally; completion delivery is automatic, not a parent message. If nothing
  changed, save one short note and stop without duplicate no-update reports.
