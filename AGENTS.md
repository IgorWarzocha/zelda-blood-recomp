Build a game-specific native Zelda PC recompilation, not merely correct Rust.
The goal is full-speed 60 FPS movies and playable 60 FPS gameplay with correct
audio, frame pacing and responsive input on Igor's normal desktop. Every module
serves that goal; local correctness or benchmark wins are not game acceptance.

- Do not add temporary convenience workarounds or comments excusing unfinished
  implementation. Weed them out during ordinary work, not a repository-wide sweep:
  encountering a workaround or a comment defending one is an immediate action,
  not a TODO or report for later. Check its necessity briefly, then fix the owning
  implementation and remove the unnecessary workaround and its rationale in the
  same work session. Do not merely delete the comment or bypass a guard.
- Retain a workaround only for a concrete recompilation/emulation requirement or
  hardware/API/driver limitation, such as a guest shading feature the host GPU
  cannot express directly. Name that constraint and preserve guest semantics.
  Missing implementation, reference precedent and "for now" are not constraints.
- Keep comments for non-obvious hazards, invariants and necessary compatibility
  boundaries. Remove stale explanations; never let a temporary compromise become
  precedent or policy.

- Move fast. Go bold. Try substantial, reversible architecture experiments;
  do not substitute tiny safe optimisations for making the game playable.
  Implement meaningful runnable increments, build, run the game, then keep,
  change or revert. No reviewer agents or review cycles unless Igor asks.
- Promote demonstrated significant real-game improvements to the normal path;
  remove their experimental switches and labels, retaining necessary visible
  capability fallbacks. Do not leave proven gains opt-in.
- Explorers supply evidence and constraints, not permission to act. Own the
  trade-off: try substantial reversible fixes on credible mechanisms, measure
  the real game, and keep or revert. Unmeasured benefit is not a veto.
- Optimise for playable frame rate and responsiveness, not minimum RAM/VRAM
  use. Spend available memory and concurrency when they improve the game.
  State experimental coherency risks; do not require universal proof before
  trying an explicitly labelled, reversible experiment.
- Finish performance work across the whole scope. Smaller gains add up; don't
  dismiss them just because a larger bottleneck exists.
- Retain aggressive cuts to identified overhead when they preserve correctness.
  No observed FPS gain is not grounds for reverting: another bottleneck can mask
  the benefit. If a change breaks something or regresses performance, fix it first.
  Revert only when the approach proves unsound, not for a fixable implementation
  defect or absent gains.
- Use one combined movie/menu/forest-load run, not routine paired benchmarks.
  At 60 seconds inspect progress, crashes and responsiveness; decide whether to
  continue or stop. This is a checkpoint, not a kill deadline. Attempt actual forest
  gameplay; loading progress or a black screen never establishes playable FPS.
- Target current APIs, toolchains and native hardware capabilities, not a reference
  emulator's historical compatibility ceiling. Challenge software emulation and
  CPU fallbacks where newer hardware support can replace them; implement and measure
  the native path. Reference age is not justification, nor a version bump a speedup.
- Design CPU scheduling and graphics around current emulator techniques.
  Separate recording, submission, physical completion and CPU-visible results.
  Keep independent work flowing while earlier GPU submissions execute.
- Express dependencies with queue ordering, barriers and resource ownership.
  Wait for the required work at a real consumer boundary. Do not make every
  operation globally complete as a substitute for modelling its dependencies.
- Keep resources alive through actual completion. Preserve CPU access, aliases
  and guest-visible events when deferring work. Native guest loads and stores
  bypass some host hooks, so deferred visibility needs a concrete coherency path.
- Trace the relevant working C or upstream boundary briefly, then implement
  and run. Establish cross-crate ownership without turning discovery into an
  exhaustive audit or patching another failing address in isolation.
- Think like a recompiler and emulator engineer: eliminate repeated translation,
  dispatch and memory-access overhead; retain useful specialisations and GPU
  residency; replace global waits with real dependencies. Borrow proven upstream
  mechanisms where they fit. AOT and native APIs alone do not guarantee speed.
- Standing optimisation goal: make checks cheaper and round trips less frequent.
  Prefer coarse, authoritative identity/generation checks before exact work;
  reuse valid proofs and batch transfers, queries and synchronisation at real
  dependency boundaries. Preserve guest semantics, invalidation and visible
  failures; never trade correctness for fewer checks or conceal failed work.
- Act on expensive redundant work when you encounter it, without waiting for an
  optimisation assignment. Briefly establish what the work protects, then remove,
  amortise or replace the repeated cost in the owning implementation and validate
  the change. Coordinate shared ownership rather than editing across an active
  owner. This is encounter-driven maintenance, not permission for an unrelated
  audit; an unmeasured speedup alone is not a reason to leave obvious waste intact.
- Use just-in-time compilation and runtime specialisation where they improve
  real-game throughput, startup or responsiveness; combine them with AOT where
  useful rather than forcing either approach everywhere. Reuse compiled results,
  invalidate only changed dependencies, and prepare known work during loading or
  in the background instead of introducing compilation stalls into gameplay.
- Profile the actual game path. Remove demonstrated serialisation before adding
  workers or tuning affinity. Do not optimise only an unused or narrow fast path.
- Make evidence-backed trade-offs and state their limits. Conservative fallbacks
  must be visible and bounded, not silently become the normal architecture.
  Never fake completion, discard guest operations or invent successful service
  replies and frames to conceal missing behaviour.
- No tests, synthetic inputs or test scaffolding unless Igor asks. Benchmark only
  performance changes where measurement informs a decision, not every edit.
  Owners use captured real workloads and scoped builds. Validate bug fixes in
  the game; don't delay integration for benchmark coverage.
  Run bounded CPU/GPU measurements autonomously; coordinate
  short, uncontended timing windows directly with peers, not through the parent.
  Whole-game acceptance stays with the integrating agent; local speedups do not
  establish playability.
- Benchmark to decide, not exhaustively characterise. Default to one before/after
  comparison within 60 seconds total. Stop once decisive; ask before extending
  the budget. No automatic repeat matrices or rerun loops.
- Commit each coherent runnable change, including experiments, with validation
  status. Keep it reversible; do not accumulate changes waiting for acceptance.
- Keep module benchmarks as runnable repo scripts. At handoff, update nested
  AGENTS.md with local boundaries, pitfalls and benchmark entry points, not a
  task diary. Keep captured game data private.
- Own compiler sources and build recipes here. Do not use the C checkout as an
  include path or borrow its runtime tools. Keep private generated game inputs
  separate from compiler dependencies.
- C reference sources are read-only at `/home/igorw/Work/zelda-pc` (desktop
  SSHFS view of the server checkout); `Documents/zelda_pc` is staging, not source.
  Consult `SOURCE-MAP.md` before reference work; resolve stale file paths within
  the real checkout rather than declaring the reference unavailable.
- This is our codebase, not somebody else's structure to patch around. Own its
  architecture and future maintenance as well as the requested behaviour. Change
  the structure within your area when needed; coordinate shared boundaries.
- Do not keep appending to godfiles. Before extending an overloaded module,
  extract the relevant coherent responsibilities and consolidate duplicated
  logic in the same work. Fix nearby structural debt you encounter, not merely
  report it or defer it until after the next bug.
- Keep touched handwritten source files below 500 physical lines. Before a
  functional change to a file at or above that limit, or one that would cross
  it, extract coherent responsibilities and bring the affected modules below
  the limit. Edits needed for that extraction and its wiring are allowed; do
  not append the fix first and promise a later split. Generated code is exempt,
  not an excuse to relabel handwritten logic. Check touched file sizes before
  handing off a change.
- Keep modules focused with narrow interfaces. Separate translation, resource
  ownership, scheduling and diagnostics where they are distinct concerns; do
  not disguise a monolith with arbitrary file chunks, include fragments or
  giant shared context objects. The size limit does not excuse bad boundaries.
  Keep restructuring local to the work and preserve behaviour; no unrelated
  repository-wide cleanup detours.
- Keep crate-local pull requests to one crate. Workspace-wide migrations and
  test removals land together. Only the integrating agent publishes `main`.
- Publish substantial validated advances to both GitHub and Origin. Merge
  worthwhile PRs once concrete findings are resolved, then integrate and validate
  them in the game. Do not leave useful changes indefinitely at the comment stage.
- Use the `explorer` role for sustained investigation and the `general` role for
  implementation, including the integrating agent. Switch the same informed
  agent when its work changes so role-based model selection follows the task.
  Keep Fast off.
- Delegate distinct implementation scopes in parallel, then let the batch finish.
- Save the completion checkpoint and end the turn naturally. Never use agent
  messaging to tell the parent that work is complete; completion delivery is
  automatic. Peer coordination and genuine blockers remain separate.
- If nothing changed, save one short checkpoint note and stop. Do not post
  no-update messages to chat, Board or peers, or fan out duplicate status reports.
- Owners use separate explorers for independent investigations while
  retaining implementation ownership. Keep codebase exploration separate from
  vendor/C/reference exploration; reuse those agents for related follow-ups rather
  than closing them after one answer. Coordinate shared reference findings instead
  of duplicating audits. Reference checkouts remain read-only.
- Use `tools/AGENTS.md` for background build/game execution and owner-specific
  reporting. Deliver evidence to participating owners, not identical log broadcasts.
- Read `RUNTIME-EVIDENCE.md` before runtime investigation or optimisation. Update
  its sanitised findings when game evidence changes; never publish raw captures.
- Keep area ownership split across CPU/recompiler, kernel/scheduling, shader
  compiler, NVN/resources and Vulkan/presentation. Activate owners for concrete
  work. Delegate audio to a dedicated sixth owner when needed; the integrating
  agent does not implement audio changes.
  Owners may build and benchmark their frozen modules. Do not overlap edits or
  builds against moving dependencies. End the turn while agents work, then
  integrate and validate the completed batch.
- Keep implementation agents open through build and real-game acceptance. Return
  failures and regressions to the same owning agent; do not close on code handoff
  or spawn replacements to rediscover its work. Close only after verified acceptance.
