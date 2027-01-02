# Source map

## Local inputs

Keep `private-game/` out of Git and separate from disposable build outputs. Never publish game dumps, prepared executable modules, saves, game-derived binaries or driver caches.

- `private-game/oot-update/romfs/romfs.bin` and its adjacent `index.json` hold the user-supplied RomFS data.
- `private-game/oot-update/exefs/` holds the prepared executable modules used by the guest lifter and instruction tracing.
- `private-game/fsr-sdk/` holds the optional local AMD FidelityFX SDK 2.4 Vulkan provider and `ffx-vk-linux` bridge.

## Build and execution

- `workspace.blood` at the repository root owns the Blood packages for the host runtime, OS services, audio, input, NVN translation, Ampere-to-SPIR-V compiler, Vulkan renderer, guest execution bridge (`guest_bridge/`), ARM64 runtime helpers (`cpu_runtime/`), ELF metadata tool (`guest_image/`), LLVM C API shim (`llvm_sys/`), offline ARM64-to-x86-64 guest compiler (`guest_lift/`), and build/benchmark CLI (`zelda_ctl/`).
- `compiled-guest/patches/oot-native1080.patches` holds the native 1080p scene resolution and FSR 4.1 camera projection jitter patch definitions.
- `build/blood/zelda` (symlinked at `~/.local/bin/zelda`) is the single Blood entrypoint: zero args plays directly on the desktop; `zelda build|bench|ab|verdict|report|compare|pin|runs|gen-kernels|watch|notify` delegates to `build/blood/zelda-ctl`. It loads the locally linked native guest library at `build/compiled-guest/oot-rust-native.so` (see [compiled-guest/README.md](compiled-guest/README.md)).
- `build/profile-blood/` holds local saves, settings, identity, the driver shader cache and preparation state.
- Host Vulkan bindings are generated from `vk.xml` by `tools/gen_blood_vulkan.py`, HUD font atlases are baked by `tools/bake-hud-font.py`, and internal shaders in `gpu/shaders/` are compiled into `gpu/src/kernels.blood` by `zelda gen-kernels`.
