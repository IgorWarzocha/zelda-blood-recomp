# Compiled guest execution

Build the game's native execution library from its checked original ExeFS and
execution manifest. The normal product uses the Rust `native-guest` compiler,
Rust image metadata and Rust execution bridge. Small assembly gateways own
stack transfers after Rust returns. Generated C and the C bridge are migration
controls.

## Build the normal library

Use Rust 1.100.0 on x86-64 Linux, Clang and LLD. Generate the private execution
manifest with the [bundled frontend](codegen/README.md), preserving the original
image and optional patch definitions.

```sh
cargo build --release -p lifter --features native --bin native-guest
cargo build --release -p guest-image -p guest-bridge
python3 compiled-guest/tools/link_guest.py \
  --manifest /path/to/private/execution.json \
  --expected /path/to/private/expected.json \
  --exefs /path/to/private/exefs \
  --image-tool target/release/guest-image \
  --native-compiler target/release/native-guest \
  --bridge target/release/libguest_bridge.a \
  --rustc "$(command -v rustc)" \
  --tick-hz 31250000 \
  --execution-revision "$(git rev-parse HEAD)" \
  --out build/compiled-guest/current/oot-rust-native.so
```

Choose a new output path for each candidate. The linker refuses to replace an
existing library. It checks the original modules and image patches, requires
every declared guest entry, and rejects unresolved native symbols. The adjacent
`oot-rust-native-objects` directory retains private source maps, module objects,
and the exact compiler, source and linked ELF identities. `--native-jobs` bounds
concurrent module processes and defaults to three. `--native-workers` sets the
total CPU budget shared by those processes. Its default respects CPU affinity
and the build scope's cgroup quota, including the aggregate desktop envelope.
Completed modules return capacity to the remaining module.

Within each module, admission retains the exact checked instruction words,
reachable membership, call effects and procedure ownership. Workers share a
frozen symbol inventory and use private lowering and Cranelift contexts. The
object owner publishes code, relocations and source-map rows in original entry
order. Separate bounded output credits let workers continue while an earlier
core is still compiling, without retaining an unbounded completed suffix.
The original per-entry symbol colocation promises survive early declaration.

The direct `native-guest emit` and qualification commands accept `--jobs COUNT`.
Use `--jobs 1` for a serial comparison through the same planning and publication
path. Slice capture and replay retain their single data-definition owner.
Worker count does not enter the emitted code identity.

Load this product with the host or game runner's `--native-code` argument.
Check the run receipt for `backend: rust-native` and the exact loaded ELF identity.
A host rebuild alone does not update the guest library.

For a bridge-only change, replace `--native-compiler` with
`--reuse-native-emission /path/to/original/native-emission.json`. The original
manifest, compiler sources and execution revision must still match. This reuses
the admitted native objects and source maps while linking the changed bridge.
Changed instruction lowering requires fresh emission.

## Calls and continuations

The manifest retains every public entry and nominates original procedures from
unambiguous unwind extents. The native compiler independently proves each
procedure's reachable fragments. Qualified local continuations share one core,
while every original public entry remains addressable. Unsupported metadata,
special control or an unproved edge keeps ordinary fragment routing.

Known calls use their immutable linked entry after live stop, scheduling and
override admission. Closed call graphs can publish only the proved register
effects. Other admitted public calls publish the complete dirty state before
entering the original native shim. Changed thunk targets and declined admission
keep ordinary dispatch. Procedure seams retain their live guards.

Each native thread has a base guest stack. Blocking callbacks park that stack.
Native fibres have separate execution stacks and register files and can migrate
between workers. Rust returns a switch or jump action before assembly changes
stacks. Nested guest entries keep separate continuation chains. The receiving
worker supplies the complete host floating-point environment to host callbacks.
See the [bridge ABI](bridge/ABI.md) for the continuation contract.

Native memory accesses use mapped guest addresses directly. The host validates
the loaded modules, expected hashes and original image patch words before guest
workers start. Optional patch switches must be configured before execution.
Stop remains cooperative at dispatch and service boundaries.

## Migration and text-layout controls

`tools/build.py` builds explicit generated-C or mixed execution controls. Its
`--native-compiler` expects `native-object`, unlike the production linker's
`native-guest`. Keep those controls separate from normal acceptance.

The mixed builder supports `--layout-profile RUN`, `--layout-profile-dso EXACT_SO`
and the exact `--native-retain-entries` inventory. A qualified ordered ELF gets
an adjacent `.so.hot-rx` companion. Keep them together. The host logs whether
the hot prefix actually received 2 MiB backing. Unsupported mappings fall back
to ordinary file-backed RX. `ZELDA_GUEST_ORDINARY_RX=1` selects that ordinary
mapping for an exact same-ELF comparison. Historical mixed-image results do not
qualify the current Rust-only image.

Keep the game inputs, generated code, binary products and raw execution captures
private. A successful build establishes complete linking, not playable Forest,
movie, audio or input acceptance.
