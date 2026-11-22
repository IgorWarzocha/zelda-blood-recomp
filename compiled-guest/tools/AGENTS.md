# Build exact native execution artifacts

Pipeline independent build units as soon as their inputs are admitted. Preserve
validated execution objects across bridge-only changes so iteration does not
repeat compilation whose source and ABI dependencies are unchanged.

- Use the requested machine scope. `build.py` normally distributes generated
  Clang chunks through `--compile-server`; `--desktop-only` selects one machine.
  Admit each verified remote lane while local work proceeds. Preprocessing,
  transfer, compilation and checking can overlap across independent units; a
  missing or mismatched configured server remains a visible failure.
- Preprocess the exact routed compilation, including its weak/noinline header.
  Cache identity binds those bytes, emission flags and actual Clang/LLVM bytes.
  Carry the validated input/object owner through later phases; names and mtimes
  identify lookup candidates, not equivalent code.
- With `--native-compiler`, use a release compiler and preserve the prior routed
  inventory through `--native-retain-entries` when expanding support. Recompile
  routed baseline chunks with the matching header. Native selection and final
  mixed linking remain local.
- Reuse mixed execution objects through `--reuse-execution-objects DIR
  --execution-revision COMMIT`. Its source boundaries, tables, original link
  inventory and object hashes establish eligibility; keep those receipts intact.
  Rebuild when an execution compiler, Cpu, helper or generated-input dependency
  changes. AGENTS.md instructions are documentation, not execution inputs. Record
  those excluded paths while retaining the true execution revision and exact
  object hashes. Check deletions and new source paths as well as tracked edits.
  A bridge-only rebuild can retain eligible execution objects. When the
  exact objects are unavailable, create a fresh candidate and distinguish its
  host-selected ISA/toolchain from the previous artifact.
- Use the existing `run_resources`/`cpu_envelope` ownership for concurrent work.
  Builds and preparation share the parent CPU envelope; cleanup stops the owned
  child scope. Choose worker admission from that live budget instead of retaining
  a fixed count from an earlier machine or experiment.
- Keep preprocessed inputs, object caches and distribution receipts private.
  Build a separate candidate library, preserve the accepted output for rollback,
  and hand the exact artifact to game acceptance. Compiler job success establishes
  compilation, while the integrating owner establishes runtime behaviour.
