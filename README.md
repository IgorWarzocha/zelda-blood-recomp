# Zelda Rust recomp

Workspace for the Rust port of the Zelda recompilation runtime.

Bring-up is in progress. Rendering and gameplay acceptance are not complete.

## Rendering settings

FSR Quality is on by default. It renders the 3D scene at 1280x720 and
reconstructs a 1920x1080 image. `TOTK_FSR411_PRESET=balanced` renders at
1130x636 and `performance` renders at 960x540. Use `off` for native 1080p
when diagnosing rendering. Preset changes require a restart. Active presets
require a matching regenerated guest library with scene parameters.

FSR requires supported Radeon features and the official AMD FidelityFX SDK 2.4 Vulkan provider. See [SDK setup and Radeon qualification](fsr/sdk/README.md).
It processes qualified HDR scene inputs with real depth and estimated motion.
Movies and UI are not FSR input. Unsupported scene or reconstruction boundaries
stop with an error. The presets still require real-game visual validation.

Build instructions:

- [Private guest-code generation and native library](compiled-guest/README.md)
- [Shader compilers](shader/README.md)

The C host runtime is not linked. Compiler sources and build recipes are kept
in this project. Private game inputs, generated code and matching private patch
manifests must stay outside Git.

The linked host is GPL-3.0-or-later. See [LICENSE](LICENSE) and the component
third-party notices.
