# Private guest-code generation

This frontend discovers AArch64 public entries and emits the checked execution
manifest used by the Rust native compiler. It retains original instruction,
patch and continuation identities, and nominates unambiguous original unwind
procedures for independent proof by the compiler. It runs at build time.

Use uv with the versions pinned in `requirements.txt`. Its shared per-user cache
reuses dependencies and the execution environment across runs, without installing
packages into system Python. Rust 1.100.0, Clang and LLD are needed for the subsequent native-library build.

Generated code and private patch manifests must remain outside Git. Use an
ignored directory for output. A patch manifest must match the exact prepared
game build. The generator checks its original instruction words before lifting.

```sh
uv run --no-project --no-python-downloads \
  --with-requirements compiled-guest/codegen/requirements.txt \
  python compiled-guest/codegen/recomp/gen.py \
  --exefs /path/to/private/exefs \
  --patches /path/to/private/matching.patches \
  --execution-manifest \
  --out build/generated/oot-update
```

Omit `--patches` only when generating an intentionally unpatched input. For an
existing patched native library, preserve its matching manifest when rebuilding.

Then follow the [native-library build](../README.md), passing the generated
`execution.json` and the private expected ExeFS hash manifest. Omit
`--execution-manifest` only for a generated-C migration control. Neither recipe
requires the C checkout.

The public frontend and helpers retain the working DKB Recomp snapshot at
`597b0f9e29ac18d91a707928076a9f0aa88eb06f`. File hashes are in `sources.json`.
LAS Recomp attribution and its MIT licence are retained. No private patch
manifest, ExeFS module or generated game code is bundled here.
