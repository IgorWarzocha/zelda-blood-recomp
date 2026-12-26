# Source map

## Local inputs

Keep `private-game/` out of Git and separate from disposable build outputs. Never publish game dumps, prepared executable modules, saves, game-derived binaries or driver caches.

- `private-game/oot-update/romfs/romfs.bin` and its adjacent asset index hold the user-supplied RomFS data.
- `private-game/oot-update/exefs/` holds the prepared executable modules used by the guest lifter and instruction tracing.
- `private-game/fsr-sdk/` holds the optional local AMD FidelityFX SDK 2.4 Vulkan provider and `ffx-vk-linux` bridge.

## Build and execution

- `workspace.blood` at the repository root owns the Blood packages for the host runtime, OS services, audio, input, NVN translation, Ampere-to-SPIR-V compiler, Vulkan renderer, guest execution bridge (`guest_bridge/`), ARM64 runtime helpers (`cpu_runtime/`), and ELF metadata tool (`guest_image/`).
- `lifter/` holds the offline Rust Cranelift ARM64-to-x86-64 guest compiler (`native-guest`). Zero Rust executes at runtime.
- `compiled-guest/patches/oot-native1080.patches` holds the native 1080p scene resolution and FSR 4.1 camera projection jitter patch definitions.
- `tools/zelda.py` delegates to `tools/run-game.py` for play and benchmark runs.
- `build/blood/zelda` is the compiled Blood host binary. It loads the locally linked native guest library at `build/compiled-guest/oot-rust-native.so` (see [compiled-guest/README.md](compiled-guest/README.md)).
- `build/profile-blood/` holds local saves, settings, identity and prepared shader state.
- Host Vulkan bindings are generated from `vk.xml` by `tools/gen_blood_vulkan.py`, and internal compute and clear shaders in `gpu/shaders/` are compiled into `gpu/src/kernels.blood` by `tools/gen_blood_kernels.py`.
