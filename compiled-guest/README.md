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

Use the host or game runner's `--native-code` option to qualify a new
product. After qualification, point the default
`build/compiled-guest/oot-rust-native.so` symlink at the exact new product.
Keep its execution receipt and any adjacent `.so.hot-rx` companion beside
the target ELF. The runner resolves the symlink before checking them.
A host rebuild alone does not update the guest library.

For a bridge-only change, replace `--native-compiler` with
`--reuse-native-emission /path/to/original/native-emission.json`. The original
manifest, compiler sources and execution revision must still match. This reuses
the admitted native objects and source maps while linking the changed bridge.
Changed instruction lowering requires fresh emission.

## Use a retained layout profile

When a completed original profile is available, nominate its run directory
once per checkout:

```sh
mkdir -p build/compiled-guest
ln -s /absolute/path/to/completed-run build/compiled-guest/layout-profile
```

The normal strict link command uses that nomination automatically. It
takes the exact unstripped ELF path from the run. Keep the original
execution receipt and profiling data in place. The linker logs a named
ordinary-RX fallback if the nomination is absent or ineligible. It does
not search old captures or turn a bad native link into a successful build.

For strict paired qualification, name both the run and the exact unstripped
`.so` explicitly. A profile admission failure then stops the build:

```sh
--layout-profile /path/to/completed-run \
--layout-profile-dso /path/to/original/oot-rust-native.so
```

Use `--reuse-native-emission` from that image's object directory and retain its
original `--execution-revision`. This reuses complete native objects and source
maps. The profile must identify the same original image, module objects, native
compiler, ISA and source maps. Changed guest code needs a profile of that code.
The reader uses `perf` and Python `pyelftools` and counts sampled instructions on
identified guest workers. Callchain appearances do not contribute weights.

Choose a new `--out candidate.so`. The linker also writes
`candidate-unordered.so` from the same complete inputs. Both images have isolated
2 MiB-aligned RX segments. The ordered image has
`candidate-objects/execution-product.json`. Its control has
`candidate-objects/execution-product-unordered.json`. Pass the matching receipt
with the game runner's `--native-product` option. Both receipts retain the same
native object and source-map identities, and identify their actual linked ELF.
Private layout receipts record the profile, preserved function extents and the
measured change in the sampled 90% text prefix.

An ordered prefix that meets the existing bounded admission receives an adjacent
`.so.hot-rx` companion. Keep the companion with its exact ordered image. At load,
the host checks the live file and mapping before requesting 2 MiB backing.
Unsupported mappings retain ordinary file-backed RX. For a comparison of backing,
use the same ordered image on both legs and set `ZELDA_GUEST_ORDINARY_RX=1` on the
ordinary leg. The unordered control never receives a companion. A smaller linked
prefix does not establish fewer hardware misses or faster gameplay.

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

## Migration controls

`tools/build.py` builds explicit generated-C or mixed execution controls. Its
`--native-compiler` expects `native-object`, unlike the production linker's
`native-guest`. Keep those controls separate from normal acceptance.

The mixed builder retains its older profile-ordering control with the exact
`--native-retain-entries` inventory. Historical mixed-image measurements do not
qualify the current Rust-only image. Use the production linker for normal native
layout work.

Keep the game inputs, generated code, binary products and raw execution captures
private. A successful build establishes complete linking, not playable Forest,
movie, audio or input acceptance.
