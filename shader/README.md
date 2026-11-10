# Shader compilation

The Rust host lowers native Ampere shaders with the bundled Eglantine headers,
then translates them to SPIR-V with the project's `totk_xlate` tool. Neither
build step needs the old C checkout.

Build the translator on x86-64 Linux with Python 3, Git, the .NET 10.0.403 SDK
or a later patch, the native Clang toolchain and `spirv-opt`:

```sh
python3 shader/tools/build_translator.py
cargo build --release -p host
```

The translator builder validates the vendored source and patches a disposable
copy under `build/xlate`. It produces `build/xlate/totk_xlate` and its matching
`.id`. Keep those two files together. The identity covers the source, optimiser
and executable so a compiler change invalidates the shader cache.

The .NET SDK is needed only to build the NativeAOT tool. The game machine does
not need a .NET runtime. Native cooperative-matrix translation requires the
same `spirv-opt` executable used at build time.

The host still needs the private game inputs and a matching compiled guest
library. Building the compiler does not establish rendering or gameplay.

See [third-party notices](THIRD_PARTY_NOTICES.md) for source pins and licences.
Eglantine is GPL-3.0-or-later, including when linked into the host.
