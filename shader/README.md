# Shader compilation

The host compiles original Ampere shaders directly to SPIR-V with
[`ampere-spirv`](../ampere-spirv). It retains the original task and mesh pairing,
specialises against the execution device and queued resource types, and validates
optimised modules with SPIRV-Tools. No Maxwell conversion, external shader
translator or .NET SDK is required.

Build with the Rust toolchain, a C++ toolchain, `pkg-config` and the maintained
SPIRV-Tools libraries and command-line tools:

```sh
cargo build --release -p host
```

Archive discovery preserves checked original sources and program ownership.
Live requests retain their complete native specialisation for cold compilation
and later preparation. The compiler and optimiser identities qualify reusable
artifacts. Historical Maxwell outputs are not native source inputs.

The host still needs the private game inputs and a matching compiled guest
library. Building the compiler does not establish rendering or gameplay.

See [third-party notices](THIRD_PARTY_NOTICES.md) for the inherited interfaces
and upstream compiler mechanisms retained in this GPL-3.0-or-later project.
