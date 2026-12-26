# Compiled guest execution

Build the game's native execution library in one command with the unified Blood
compiler (`guest_lift/`) backed by system `libLLVM-23` (`llvm_sys/`). It runs
manifest generation, parallel tiered LLVM + shim emission, in-process ELF
metadata generation (`guest_image/`), gateway/continuation assembly, and
`ld.lld` linking. Zero Rust or Python runs during guest compilation or at
runtime.

## Build the library

Requires Blood 0.0.23, system `libLLVM-23` (`/usr/include/llvm-c`), Clang, and
LLD on x86-64 Linux.

```sh
~/.blood/bin/blood build guest_bridge --emit staticlib --release --rt-prefix zelda_guest_rt -o build/blood/libguest_bridge.a
~/.blood/bin/blood build guest_lift --release -o build/blood/guest-lift
./build/blood/guest-lift build \
  --exefs private-game/oot-update/exefs \
  --patches compiled-guest/patches/oot-native1080.patches \
  --expected build/compiled-guest/inputs/expected.json \
  --bridge-lib build/blood/libguest_bridge.a \
  --tick-hz 31250000 \
  --jobs 16 \
  --opt O1 \
  --out build/compiled-guest/current/oot-rust-native.so
```

Pass `--no-patches` to skip patch loading, or omit `--expected` to compute
ExeFS SHA-256 hashes directly from `--exefs`. The builder writes the linked
shared object and an adjacent `oot-rust-native-objects/` directory holding
`execution.json`, module objects (`objects/`), `image.o`, `gateway.o`,
`continuation.o`, `exports.map`, `link.rsp`, and `execution-product.json`.

### Tiered compilation and layout profiles

To avoid LLVM's single-core tail on gigantic cold functions, `guest-lift`
isolates functions `>= 4 KiB` (and hot profiled functions) into their own
shards, schedules shards largest-first by quadratic instruction weight, and
compiles cold functions `>= 16 KiB` with `function(mem2reg)` at
`CodeGenLevelNone`.

Pass `--layout-profile /path/to/completed-run` (and optionally
`--layout-profile-dso /path/to/sampled/oot-rust-native.so`) to:

- Promote hot guest functions covering the top 85% of `cpu-clock:u` samples to
  `-O2` (even when larger than 16 KiB).
- Emit `guest-symbol-order.private.txt` and link with
  `-Wl,-z,max-page-size=0x200000 -Wl,-z,separate-loadable-segments -Xlinker --symbol-ordering-file=...`.
- Write a bounded `ZELDAHOT01` `.so.hot-rx` companion when the ordered 90%
  prefix fits within 16 × 2 MiB pages.

## Activating a candidate

Qualify a new library with `zelda bench --static --no-build --native-code <path>`,
then point `build/compiled-guest/oot-rust-native.so` at the qualified library.
Keep the adjacent `oot-rust-native-objects/` directory and any `.so.hot-rx`
companion beside the target `.so`.

## Individual subcommands

`guest-lift` also exposes each stage separately:

- `guest-lift manifest --exefs DIR --out DIR [--patches FILE] [--modules LIST]`
- `guest-lift audit EXECUTION_JSON EXEFS MODULE OUT_DIR`
- `guest-lift emit EXECUTION_JSON EXEFS MODULE OUT_DIR [--jobs N] [--opt O0|O1|O2] [--verify]`
