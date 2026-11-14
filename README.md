# Zelda Rust recomp

Workspace for the Rust port of the Zelda recompilation runtime.

Bring-up is in progress. Rendering and gameplay acceptance are not complete.

## Rendering settings

The default is native 1920x1080 with inexpensive aspect-preserving scaling to
the window. FSR is off by default. `TOTK_FSR411_PRESET` selects `off`, `quality`,
`balanced` or `performance`. The active presets render the scene at 1280x720,
1130x636 or 960x540 and reconstruct a 1920x1080 result. Preset changes require a
restart and a matching regenerated guest library. A fixed-1080 guest library
cannot apply these presets.

FSR requires the supported Radeon features and private FSR 4.1.1 INT8 assets.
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
