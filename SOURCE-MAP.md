# Zelda recompilation source map

## Local inputs

Keep `private-game/` out of Git and separate from disposable build outputs. Never publish the dump, prepared modules, saves, game-derived binaries or caches.

- `private-game/oot-update/romfs/romfs.bin` and its adjacent asset index hold the user-supplied RomFS data.
- `private-game/oot-update/exefs/` holds the prepared executable modules. Trace the matching original instructions here.
- `private-game/fsr-sdk/` holds the [Vulkan provider and Linux bridge](fsr/sdk/README.md).

## Execution

- `tools/zelda.py` delegates to `tools/run-game.py`. Launch with `zelda`. Use `zelda play --visible-gamescope` for workspace 5.
- `tools/run_prewarm.py` owns the default game root and checks preparation receipts. The [shader compiler](shader/README.md) translates Ampere shaders for Vulkan.
- `target/release/host` loads `build/compiled-guest/oot-rust-native.so`. Keep the [selected guest library](compiled-guest/README.md), its symlink target and its adjacent object directory together.
- `build/profile-rust/` holds live saves, settings, identity and shader caches. Never clear the entire profile to reset caches.
- See [runner guidance](tools/AGENTS.md) for captures and benchmarks.
