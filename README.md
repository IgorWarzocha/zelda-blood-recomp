# Zelda Rust recomp

Workspace for the Rust port of the Zelda recompilation runtime.

Bring-up is in progress. Rendering and gameplay acceptance are not complete.

Build instructions:

- [Private guest-code generation and native library](compiled-guest/README.md)
- [Shader compilers](shader/README.md)

The C host runtime is not linked. Compiler sources and build recipes are kept
in this project. Private game inputs, generated code and matching private patch
manifests must stay outside Git.

The linked host is GPL-3.0-or-later. See [LICENSE](LICENSE) and the component
third-party notices.
