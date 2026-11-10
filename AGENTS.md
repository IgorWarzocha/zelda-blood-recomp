Build a game-specific native PC recompilation that plays well. Acceptance includes
prerecorded movies, real gameplay, frame pacing and responsive input. Booting,
compiling and occupying more cores or memory are not performance acceptance.

- Design CPU scheduling and graphics around established emulator techniques.
  Separate recording, submission, physical completion and CPU-visible results.
  Keep independent work flowing while earlier GPU submissions execute.
- Express dependencies with queue ordering, barriers and resource ownership.
  Wait for the required work at a real consumer boundary. Do not make every
  operation globally complete as a substitute for modelling its dependencies.
- Keep resources alive through actual completion. Preserve CPU access, aliases
  and guest-visible events when deferring work. Native guest loads and stores
  bypass some host hooks, so deferred visibility needs a concrete coherency path.
- Before changing scheduling or graphics ownership, trace the full relevant
  path in the working C reference and upstream implementations. Establish the
  cross-crate contract before patching another failing address in isolation.
- Profile the actual game path. Remove demonstrated serialisation before adding
  workers or tuning affinity. Do not optimise only an unused or narrow fast path.
- Make evidence-backed trade-offs and state their limits. Conservative fallbacks
  must be visible and bounded, not silently become the normal architecture.
  Never fake completion, discard guest operations or invent successful service
  replies and frames to conceal missing behaviour.
- Do not add tests, synthetic probes or test scaffolding unless Igor explicitly
  asks. Use real-game execution for acceptance. Builds and retained checks do not
  establish that the game works.
- Own compiler sources and build recipes here. Do not use the C checkout as an
  include path or borrow its runtime tools. Keep private generated game inputs
  separate from compiler dependencies.
- Keep files focused and navigable. Split multi-concern modules, not files that
  merely cross an arbitrary line count.
- Keep crate-local pull requests to one crate. Workspace-wide migrations and
  test removals land together. Do not push `main` yourself.
- Sub-agents must inherit the parent model with Fast off. Do not request
  grok-4.7-high-fast or another Fast variant.
