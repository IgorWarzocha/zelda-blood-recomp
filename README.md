# Zelda Recomp (Rust runtime snapshot)

This `rust` branch preserves the earlier Rust host runtime and Vulkan renderer for the Switch 2 Ocarina of Time native Linux PC recompilation. Active development moved to the default [`blood`](https://github.com/IgorWarzocha/zelda-rust-recomp/tree/blood) branch, where the host runtime, shader compiler, and Vulkan renderer were rewritten in [Blood](https://github.com/anomalyco/blood).

Built by orchestrating teams of coding agents and kept public alongside `blood` so readers can compare both versions directly. The full story is in [I Built a Software Factory Instead of Buying a Switch](https://howaboua.dev/writing/i-built-a-software-factory-instead-of-buying-a-switch/).

Fair warning: I still have not actually played through the whole game. I have run around Kokiri Forest, the Lost Woods, menus, shops, and intro movies, but most of the game beyond the opening areas has not been played through yet. Expect unverified areas, cutscenes, and rough edges further in.

No Nintendo game files, ROMs, keys, firmware, saves or AMD SDK binaries are included in this repository. You must supply your own legally dumped game files locally to build the guest library and run the game.

## Performance and Rust vs Blood comparison

Both branches run the same lifted ARM64-to-x86-64 native guest library and the same Kokiri Forest save. Measured on an AMD Ryzen 7 5800X3D with an AMD Radeon RX 9070 XT on Mesa RADV 26.3.1 at native 1080p with FSR 4.1 Native AA and uncapped presentation:

| Metric | Blood on branch `blood`, rev `914323c80` | Rust on branch `rust`, Dec 2026 baseline |
| --- | --- | --- |
| Static Kokiri Forest | 91.5 FPS, 10.9 ms/f, p99 15.2 ms | 67.9 to 71.4 FPS |
| 360-degree camera pan | 100.7 FPS, 17.6 ms max, 0 frames over 25 ms | 73.4 FPS, 82.1 ms max, 24 frames over 25 ms |
| Resident VRAM | 6.7 GiB static, 7.8 GiB post-pan | 13.3 GiB |
| Peak RAM | 9.1 GiB | 10.6 GiB |
| Live shader compiles | 0 | 0 |

The Blood runtime also drops older compatibility layers and adds newer GPU and host optimisations that were not backported here. Read these figures as a comparison of the two working snapshots on one desktop machine rather than a pure language benchmark.

## Requirements

- **OS and CPU:** x86-64 Linux with `/dev/udmabuf` readable by your user.
- **GPU and driver:** Vulkan 1.4 capable GPU. Tested on AMD Radeon RX 9070 XT with Mesa RADV `26.3.1`.
- **Toolchains:** Rust and Cargo `1.100.1`, Clang, LLD, CMake, Ninja, Python 3, and `glslc` from `shaderc`.
- **System libraries:** `SDL3`, `libdav1d`, `libopus`, `libvulkan`, `SPIRV-Tools`, and optional `gamescope` for the managed 1080p window mode.
- **Optional FSR:** AMD FidelityFX SDK 2.4 Vulkan binaries and [DuIslingr/ffx-vk-linux](https://github.com/DuIslingr/ffx-vk-linux) staged locally in `private-game/fsr-sdk/`. See [fsr/sdk/README.md](fsr/sdk/README.md).

## Build and play

1. Place your local ExeFS modules under `private-game/oot-update/exefs/` and your RomFS image and index under `private-game/oot-update/romfs/`.
2. Build the native guest library at `build/compiled-guest/oot-rust-native.so` following [compiled-guest/README.md](compiled-guest/README.md). See [shader/README.md](shader/README.md) for shader compiler details.
3. Build the Rust host runtime:

```sh
cargo build --release -p host --bin host
```

4. Launch the game:

```sh
python3 tools/run-game.py play
```

### Rendering settings

FSR 4.1 Native AA is on by default when the local AMD FidelityFX SDK 2.4 provider is present, rendering the 3D scene at native 1920x1080. Set `TOTK_FSR411_PRESET=quality` for 1280x720, `balanced` for 1130x636, `performance` for 960x540, or `off` to disable FSR at native 1080p. Preset changes require a restart. Movies and UI stay outside FSR input.

## Agent skills and workflow

The repository includes the project-specific agent skills used to profile, debug, and optimise the runtime under [`.agents/skills/`](.agents/skills/), covering runtime performance benchmarking, frame-anatomy waste hunting, GPU dataflow, concurrency overlap, proof retention, recompiled code shaping, and visual debugging.

## Acknowledgements

Even where our architecture went its own way, this runtime and Vulkan renderer owe a lot to an open Switch and graphics community whose work saved weeks of guesswork:

- **[Kirikae](https://github.com/Cor3Duo/kirikae)** for ARM64 scalar decoding and Cranelift lowering foundations adapted in `lifter/`.
- **[Echora](https://github.com/Mars7x/echora)** for reachable-instruction discovery, call-summary ideas in `lifter/`, and Mesa-derived float multiply and FMA patterns in `ampere-spirv/`.
- **[DKB Recomp](https://github.com/Lucas-blip-png/dkb-pc-recomp)**, **LAS Recomp**, **MacNativeGames**, and **TotK Recomp** for early bring-up reference alongside adapted texture layout, ASTC decoding, audio effects, Horizon IPC framing, and guest codegen utilities.
- **Ryujinx** for audio DSP effects lineage and shader metadata reference.
- **deko3d**, **[Mesa](https://mesa3d.org)** RADV and NAK, **[QEMU](https://www.qemu.org)** for zero-key QARMA5 pointer authentication, **[SDL](https://libsdl.org)** for Switch HD rumble amplitude encoding, and **[DuIslingr/ffx-vk-linux](https://github.com/DuIslingr/ffx-vk-linux)** for the Linux FidelityFX Vulkan bridge.

## Licensing

The linked host is licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE) and each crate's `THIRD_PARTY_NOTICES.md` and licence files (`compiled-guest/`, `fsr/`, `ipc/`, `lifter/`, `shader/`, `vk/`, `audio/src/effects/`, `nvn/src/guest_layout/`, `player/assets/hud/`).
