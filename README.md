# Zelda Recomp

A native Linux PC recompilation runtime and Vulkan renderer for the Switch 2 Ocarina of Time remake, written in [Blood](https://github.com/anomalyco/blood) with zero Rust executing at runtime. Blood owns the host runtime, Vulkan renderer, guest execution bridge, ARM64 runtime helpers, and ELF `guest_image` CLI. Only the offline Cranelift ARM64-to-x86-64 guest lifter remains in Rust.

Built by orchestrating teams of coding agents and published so people curious about [Blood](https://github.com/anomalyco/blood) can inspect a real Vulkan renderer and compare it side by side with the earlier Rust version on the [`rust`](https://github.com/IgorWarzocha/zelda-rust-recomp/tree/rust) branch. The full story is in [I Built a Software Factory Instead of Buying a Switch](https://howaboua.dev/writing/i-built-a-software-factory-instead-of-buying-a-switch/).

No Nintendo game files, ROMs, keys, firmware, saves or AMD SDK binaries are included in this repository. You must supply your own legally dumped game files locally to build the guest library and run the game.

## Status

Fair warning: I still have not actually played through the whole game. I have run around Kokiri Forest, the Lost Woods, menus, shops, and intro movies, where the Blood runtime hits playable 60+ FPS with full audio, gamepad input, and video playback, but most of the game beyond the opening areas has not been played through yet. Expect unverified areas, cutscenes, and rough edges further in.

## Performance and Blood vs Rust comparison

The earlier Rust runtime lives on the [`rust`](https://github.com/IgorWarzocha/zelda-rust-recomp/tree/rust) branch so you can compare both snapshots directly. Measured on an AMD Ryzen 7 5800X3D with an AMD Radeon RX 9070 XT on Mesa RADV 26.3.1 at native 1080p with FSR 4.1 Native AA and uncapped presentation, using the same Kokiri Forest save and lifted native guest library:

| Metric | Blood on branch `blood`, rev `914323c80` | Rust on branch `rust`, Dec 2026 baseline |
| --- | --- | --- |
| Static Kokiri Forest | 91.5 FPS, 10.9 ms/f, p99 15.2 ms | 67.9 to 71.4 FPS |
| 360-degree camera pan | 100.7 FPS, 17.6 ms max, 0 frames over 25 ms | 73.4 FPS, 82.1 ms max, 24 frames over 25 ms |
| Resident VRAM | 6.7 GiB static, 7.8 GiB post-pan | 13.3 GiB |
| Peak RAM | 9.1 GiB | 10.6 GiB |
| Live shader compiles | 0 | 0 |
| Forest entry worst hitch | 58.5 ms | 197.7 ms in earlier Blood build |

Both branches share the same lifted guest library and test save, while the Blood runtime also strips away older compatibility layers, uses a slimmer descriptor-heap Vulkan renderer, and adds newer GPU and host optimisations. Type-checking the whole Blood workspace takes a couple of seconds. Read those numbers as a comparison of the two working snapshots on one desktop machine rather than a pure language benchmark.

## Requirements

- **OS and CPU:** x86-64 Linux with `/dev/udmabuf` readable by your user for zero-copy guest memory sharing.
- **GPU and driver:** Vulkan 1.4 capable GPU with descriptor heaps, graphics pipeline libraries, sparse buffer residency and cooperative matrix support on RDNA 4. Tested on AMD Radeon RX 9070 XT with Mesa RADV `26.3.1`.
- **Toolchains:**
  - Blood `0.0.23` at `~/.blood/bin/blood` for the host runtime, Vulkan renderer, guest execution bridge, ARM64 runtime helpers, and `guest_image` CLI.
  - Rust and Cargo `1.100.1`, Clang and LLD for the offline `native-guest` Cranelift lifter and linking the guest library.
  - Python 3 and `glslc` from `shaderc` for kernel shader generation and the launcher scripts.
- **System libraries:** `SDL3`, `libopus`, `libavcodec`, `libavutil`, `libvulkan`, `SPIRV-Tools`, and optional `gamescope` for the managed 1080p window mode.
- **Optional FSR:** AMD FidelityFX SDK 2.4 Vulkan binaries and [DuIslingr/ffx-vk-linux](https://github.com/DuIslingr/ffx-vk-linux) placed locally in `private-game/fsr-sdk/`. Without them, the game runs without FSR upscaling.

## Setup

### 1. Place your local game files

Keep all private game inputs under `private-game/`, which Git ignores:

- `private-game/oot-update/exefs/` containing your prepared executable modules.
- `private-game/oot-update/romfs/romfs.bin` and its matching `index.json`.
- `private-game/fsr-sdk/` if you want AMD FSR enabled.

### 2. Build the native guest library

Follow [compiled-guest/README.md](compiled-guest/README.md) to lift your ExeFS modules with `native-guest`, apply [compiled-guest/patches/oot-native1080.patches](compiled-guest/patches/oot-native1080.patches) for native 1080p rendering and FSR 4.1 camera jitter, and link `build/compiled-guest/oot-rust-native.so` against the Blood guest bridge and `guest_image` metadata.

### 3. Build the Blood host

```sh
~/.blood/bin/blood build host.main --symbols -o build/blood/zelda
```

If you edit any internal shader under `gpu/shaders/`, regenerate `gpu/src/kernels.blood` first:

```sh
python3 tools/gen_blood_kernels.py
```

If you need to regenerate the Vulkan bindings from your system `vk.xml`:

```sh
python3 tools/gen_blood_vulkan.py
```

## Playing

Launch with the helper script from the repository root:

```sh
python3 tools/zelda.py play
```

Useful modes and environment flags:

- `python3 tools/zelda.py play --visible-gamescope` opens a managed 1080p window on Hyprland workspace 5.
- `ZELDA_UNCAPPED_PRESENT=1` uncaps frame pacing beyond the game's default refresh interval.
- `ZELDA_FSR411_PRESET=native|quality|balanced|performance|off` picks the FSR render scale. `native` renders at 1920x1080 with FSR 4.1 Native AA by default when the local FSR provider is present, `quality` renders at 1280x720, `balanced` renders at 1130x636, `performance` renders at 960x540, and `off` disables FSR at native 1080p. Changing the preset requires a restart.

### First launch

On the first run after a driver update or host rebuild, the runtime pre-compiles the game's shader library locally with an on-screen progress bar so unvisited areas do not stall during gameplay. Subsequent launches reuse the cached driver pipelines and start directly into the game.

## Troubleshooting

- **`/dev/udmabuf refused ...`**: grant your user access to `/dev/udmabuf` with a udev rule or membership in your distribution's `kvm` or `render` group.
- **`playing without FSR`**: `private-game/fsr-sdk/` is missing or incomplete, or the active Vulkan device lacks required FSR features. The game continues at native resolution.
- **Shader cache rebuilds after updating**: shader preparation keys on the host binary, `romfs.bin`, and Vulkan driver pipeline cache UUID. Clearing `build/profile-blood/prepared/` forces a clean pre-compile without touching your saves.

## Agent skills and workflow

The repository includes the project-specific agent skills used to profile, debug, and optimise the runtime under [`.agents/skills/`](.agents/skills/), covering runtime performance benchmarking, frame-anatomy waste hunting, GPU dataflow, concurrency overlap, proof retention, recompiled code shaping, and visual debugging.

## Acknowledgements

Even where our architecture went its own way, this runtime and Vulkan renderer owe a lot to an open Switch and graphics community whose work saved weeks of guesswork:

- **[Kirikae](https://github.com/Cor3Duo/kirikae)** for ARM64 scalar decoding and Cranelift lowering foundations adapted in `lifter/`.
- **[Echora](https://github.com/Mars7x/echora)** for reachable-instruction discovery, call-summary ideas in `lifter/`, and Mesa-derived float multiply and FMA patterns in the shader compiler.
- **[DKB Recomp](https://github.com/Lucas-blip-png/dkb-pc-recomp)**, **LAS Recomp**, **MacNativeGames**, and **TotK Recomp** for early bring-up reference alongside adapted texture layout, ASTC decoding, audio effects, Horizon IPC framing, and guest codegen utilities.
- **Ryujinx** for audio DSP effects lineage and shader metadata reference.
- **deko3d**, **[Mesa](https://mesa3d.org)** RADV and NAK, **[QEMU](https://www.qemu.org)** for zero-key QARMA5 pointer authentication, **[SDL](https://libsdl.org)** for Switch HD rumble amplitude encoding, and **[DuIslingr/ffx-vk-linux](https://github.com/DuIslingr/ffx-vk-linux)** for the Linux FidelityFX Vulkan bridge.
- **[Blood](https://github.com/anomalyco/blood)** for the language behind the host runtime, guest bridge, ARM64 runtime helpers, shader compiler, and Vulkan renderer.

## Licensing

The combined host runtime and renderer are licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE) for the full licence text and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for the complete component attribution map, upstream MIT, LGPL-2.1, zlib and Apache-2.0 notices, and external dependency terms.
