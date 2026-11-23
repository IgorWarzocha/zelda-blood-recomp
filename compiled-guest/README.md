# Compiled guest execution

Runs generated guest functions under the Rust host. The shared object contains
generated game code and a small C continuation boundary. It does not link the C
host runtime. Services and scheduling return to Rust through `Host::callback`.

Build with Clang and LLD on x86-64-v3 Linux:

Generate the private inputs with the [bundled frontend](codegen/README.md),
or use an existing matching generated directory.

```sh
python compiled-guest/tools/build.py \
  --generated /path/to/generated/oot-update \
  --exefs /path/to/oot-update/exefs \
  --expected /path/to/oot-update/expected.json \
  --tick-hz 31250000 \
  --jobs 4 \
  --out build/compiled-guest/oot-update.so
```

The builder checks ExeFS hashes and compiles the generated C with PIC.
`--jobs` bounds concurrent compilations and defaults to one. To reuse
trusted matching generated objects, pass `--objects /path/to/oot-update/obj`.
That tree must contain only the matching generated module objects. Object
provenance is the caller's responsibility. Runtime objects are never linked.
Derived code and build products stay under ignored `build/`.

Mixed builds use the Rust `native-object` compiler for selected entries and
generated C for the rest. The native compiler folds eligible same-object import
thunks into their callers. The fast path reads the target from guest memory and
dispatches to it normally. If admission fails, it dispatches to the original
thunk instead.

Rebuild the release `native-object` compiler and regenerate the native objects
to pick up the lowering. Pass the rebuilt compiler via `--native-compiler` and
use `--native-retain-entries` to preserve the prior routing inventory. A
bridge-only relink cannot update these objects. Layout comparisons need fresh
function-section objects for both links, built with the same compiler and
retained inventory. The compiler writes a private `native-*.thunk-sites` receipt
alongside its objects.

## Profile-ordered guest builds

Run the mixed build on the build machine with the matching ExeFS, generated
inputs and native entry inventory. Add the following options to the build
command. The bounded CPU capture must identify the exact unstripped DSO it
profiled. The build reads it with `perf` and `pyelftools`.

```sh
# Replace the original --out option with the new path below.
--native-compiler /path/to/release/native-object \
--native-retain-entries /path/to/original-objects \
--layout-profile /path/to/performance-run \
--layout-profile-dso /path/to/profiled-guest.so \
--out build/compiled-guest/ordered/oot-update.so
```

The builder writes the ordered ELF, an unordered control, and a private layout
receipt. If the ordered hot prefix qualifies, it also writes
`oot-update.so.hot-rx`. Keep that companion beside its exact ELF. The host
uses it automatically and logs whether the hot prefix actually received
2 MiB backing. Unsupported mappings fall back to ordinary file-backed RX.

To install a retained ordered ELF from a verified layout receipt, choose a
new directory. Leave the existing guest and its companion untouched.

```sh
dest=build/compiled-guest/ordered-install
(umask 077 && mkdir "$dest" &&
  cp /path/to/ordered-guest.so "$dest/oot-update.so" &&
  python3 compiled-guest/tools/emit_hot_text.py \
    /path/to/guest-text-layout.private.json "$dest/oot-update.so")
```

Point the host or game runner at the new ELF with `--native-code`. Use
`ZELDA_GUEST_ORDINARY_RX=1` to retain file-backed RX on the same ordered ELF for
a comparison or a manual debugger attachment. The supported GDB and
symbolized profiling launches select ordinary RX automatically.

The CPU ABI and instruction-helper headers are bundled under `native/include`.
They preserve the generated code's C ABI without depending on the C checkout
or linking its host services. Private generated game sources remain build
inputs. The matching ExeFS hashes and image patches are checked separately.

Before entering, the host must validate `modules()` against its mapped layout
and `expected_hashes()` against every ExeFS file. Validate all original words
from `image_patches()`, then apply all replacements after relocation and before
sealing the images. These unconditional patches must agree with the lifted
code even when optional patch sets are off. Use `tick_hz()` for the guest counter.
`load` and `enter` are unsafe because the library executes native code and dereferences guest addresses
directly. Native memory faults remain process faults.

Each native thread has a base guest stack. A blocking callback parks its
current stack. Native fibers have separate C-only stacks and register files
and can migrate between workers. `NativeFiber::target` reserves a destination
before the host releases its catalog lock. Returning `CallbackError::Switch`
transfers that reservation to C, which switches only after Rust has returned.
A completed fiber reports `Event::FiberReturned` for the host to select its
next destination. Switching from a nested guest entry fails explicitly.

Nested entries isolate their continuation chains. Guest longjmp
and fault exits happen only inside C after Rust callbacks have returned.
The island uses private register-only jump buffers for these non-signal
continuations, rather than libc's pthread-bound longjmp implementation.
`request_stop` is cooperative at indirect dispatch and service boundaries.
Generated code without such boundaries cannot be forcibly interrupted here.

Updated loaders select the optional `cg_enter_fused` bridge entry. When an
indirect host call needs a checkpoint, both logical callbacks share one guest
FP save/restore and Rust panic boundary. The checkpoint still finishes first;
stop, fault, panic or an invalid switch prevents the host call. If it changes
the dispatch PC, C resolves the new target. Before the host-call hook, a C
helper installs the anchored grant, restores the receiving worker's full host
FP environment and reads stop without unwinding through Rust. The default
`Host::host_call_after_checkpoint` calls the ordinary handler; hosts can reuse
the exact preceding scheduler admission while retaining call-specific waits
and postflight checks. Legacy entry and old-library fallback stay supported.
Rebuilding only the bridge with compatible frozen execution objects enables
this path without regenerating guest instructions or changing the CPU ABI.

Profiling and optional generated patch sets are disabled. The SDK's PACGA uses
the reference runtime's fixed zero APGA key through `pacga`.

A successful build does not establish gameplay acceptance.
