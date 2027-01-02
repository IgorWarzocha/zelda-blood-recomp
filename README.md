# Zelda Recomp

A native Linux PC recompilation runtime, Vulkan renderer, and ARM64-to-LLVM-23 guest compiler for the Switch 2 Ocarina of Time remake, written in [Blood](https://github.com/anomalyco/blood). Zero Rust, zero Cargo, and zero Python run during guest compilation, host builds, or gameplay.

Built by orchestrating teams of coding agents and published so people curious about [Blood](https://github.com/anomalyco/blood) can inspect a real Vulkan renderer and compare it side by side with the earlier Rust version on the [`rust`](https://github.com/IgorWarzocha/zelda-blood-recomp/tree/rust) branch. The full story is in [I Built a Software Factory Instead of Buying a Switch](https://howaboua.dev/writing/i-built-a-software-factory-instead-of-buying-a-switch/).

No Nintendo game files, ROMs, keys, firmware, saves, or AMD SDK binaries are included in this repository. Supply your own legally dumped game files locally to build the guest library and play.

## Status

I still have not played through the whole game. Kokiri Forest, the Lost Woods, menus, shops, and intro movies run at 90+ FPS uncapped with full audio, gamepad input, and video playback, while areas and cutscenes further in remain unverified.

## Performance: Blood + LLVM-23 vs Rust

Measured in December 2026 on an AMD Ryzen 7 5800X3D (`znver3`) with an AMD Radeon RX 9070 XT on Mesa RADV `26.3.1` at native 1080p with FSR 4.1 Native AA and uncapped presentation, using the same Kokiri Forest save. Current numbers are in [PERF-REPORT.md](PERF-REPORT.md).

| Metric | Blood + LLVM-23 (`blood` branch) | Earlier Blood + Cranelift | Rust (`rust` branch, Dec 2026) |
| --- | --- | --- | --- |
| Static Kokiri Forest FPS | **92.2 mean** (median 92.3, p10 91.3) | 86.6 mean (p10 78.2) | 67.9 to 71.4 |
| Frame time | **10.8 ms/f** (p99 14.8 ms) | 11.5 ms/f (p99 17.2 ms) | 14.0 to 14.7 ms/f |
| GPU gfx busy | 9.7 ms/f (89%) | 9.5 ms/f (82%) | — |
| Resident VRAM | **6.7 GiB** | 6.7 GiB | 13.3 GiB |
| Peak RAM (RSS) | **8.7 to 9.5 GiB** | 9.8 GiB | 10.6 GiB |
| Guest `.text` size | **437.8 MiB** | 477.0 MiB | — |
| Live shader compiles | **0** | 0 | 0 |

Guest code compiles in one command (`zelda build guest`) in about four minutes across 16 threads with native `znver3` tuning, hot-cluster `-O2` cross-function inlining when given `--layout-profile`, and a fast `mem2reg` + `CodeGenLevelNone` tier for gigantic cold functions. The host builds with `BLOOD_CPU=znver3 --release --opt 3 --lto thin --symbols` in about 25 seconds.

## Requirements

- **OS and CPU:** x86-64 Linux with `/dev/udmabuf` readable by your user for zero-copy guest memory sharing.
- **GPU and driver:** Vulkan 1.4 GPU with descriptor heaps, graphics pipeline libraries, sparse buffer residency, and cooperative matrix support on RDNA 4. Tested on AMD Radeon RX 9070 XT with Mesa RADV `26.3.1`.
- **Toolchains:**
  - [Blood](https://github.com/anomalyco/blood) `0.0.30` at `~/.blood/bin/blood`.
  - System `libLLVM-23` (`/usr/include/llvm-c`), Clang, and LLD for `llvm_sys/` and `guest_lift/`.
  - `glslc` from `shaderc` for `zelda gen-kernels`.
- **System libraries:** `SDL3`, `libopus`, `libavcodec`, `libavutil`, `libzstd`, `jemalloc`, and `libvulkan`.
- **Benchmarking and screenshots:** `gamescope`, `gamescopectl`, `ffmpeg`, and optional `perf`. Validating shaders by hand needs `spirv-val` and `spirv-dis` from `SPIRV-Tools`.
- **Optional FSR:** AMD FidelityFX SDK 2.4 Vulkan binaries and [DuIslingr/ffx-vk-linux](https://github.com/DuIslingr/ffx-vk-linux) in `private-game/fsr-sdk/`. Without them, the game runs at native 1080p without FSR upscaling.
- **Maintainer-only Python scripts:** Python 3 is only used by the two offline codegen scripts kept in [tools/](tools/) (`gen_blood_vulkan.py` for regenerating bindings from `vk.xml` and `bake-hud-font.py` for rasterising Roboto HUD glyphs).

## Agent development environment

The automated build and benchmark loop runs on **Omarchy** with **Hyprland** and expects **[Herdr Core](https://github.com/anomalyco/herdr)** (`hc`) installed. Running builds and headless **Gamescope** benchmarks through Herdr on Hyprland lets coding agents launch, screenshot, and profile the game in an isolated background display without throttling performance or hijacking your active desktop.

You can still build and play the game directly from any Linux Wayland desktop using plain `zelda`.

## Setup

### 1. Place your local game files

Keep private game inputs under `private-game/`, which Git ignores:

- `private-game/oot-update/exefs/` with your prepared executable modules.
- `private-game/oot-update/romfs/romfs.bin` and its matching `index.json`.
- `private-game/fsr-sdk/` if you want AMD FSR enabled.

### 2. Build everything

Build `zelda` and `zelda-ctl` first, then run the full guest and host build:

```sh
~/.blood/bin/blood build zelda_ctl --release -o build/blood/zelda-ctl
BLOOD_CPU=znver3 ~/.blood/bin/blood build host.main --release --opt 3 --lto thin --symbols -o build/blood/zelda
ln -sfn "$PWD/build/blood/zelda" ~/.local/bin/zelda
zelda build all
ln -sfn result-blood-znver3/oot-rust-native.so build/compiled-guest/oot-rust-native.so
```

`zelda build guest` runs manifest generation, parallel tiered LLVM-23 + entry shim emission, in-process ELF metadata (`guest_image/`), gateway assembly, `ld.lld` linking, and receipt generation in one command. See [compiled-guest/README.md](compiled-guest/README.md) for layout profiles, patch files, and individual `guest-lift` subcommands.

## Playing and benchmarking

One `zelda` command covers playing, building, and profiling:

```sh
zelda                                        # play directly on your desktop
zelda build [host|bridge|lift|ctl|guest|all] # rebuild host (znver3, opt=3, ThinLTO), bridge, lift, or guest .so
zelda bench --static --no-build              # headless Gamescope Forest benchmark + verdict + screenshots
zelda bench --static --no-build --gpu-stats --gpu-shaders --profile-cpu
zelda ab LIB_A LIB_B --rounds 2              # alternating A/B comparison of two guest libraries to cancel clock drift
zelda verdict [RUN]                          # headline FPS, GPU busy/bubble, clocks, memory, warnings
zelda report [RUN]                           # write committed PERF-REPORT.md from a clean bench run
zelda compare [BASE] [CAND]                  # compare candidate against pinned baseline, or two given runs
zelda pin [RUN]                              # pin a run as the new baseline
zelda runs                                   # list recent performance runs
zelda gen-kernels                            # compile gpu/shaders/ into gpu/src/kernels.blood
zelda watch                                  # follow live events from a running game
zelda notify MESSAGE                         # show a message in a running game
```

Host `zelda build host --pgo generate` and `--pgo use=PATH` pass straight through to Blood's built-in PGO flags.

Useful play flags and environment variables:

- `--library PATH`, `--exefs DIR`, `--romfs DIR`, `--profile DIR`, `--uncapped`
- `ZELDA_UNCAPPED_PRESENT=1` uncaps frame pacing beyond the game's refresh interval.
- `ZELDA_FSR411_PRESET=native|quality|balanced|performance|off` picks the FSR render scale (`native` renders 1920x1080 with FSR 4.1 Native AA when `private-game/fsr-sdk/` is present). Sharpness and FSR on/off switch live in the `F1` menu; changing between render-scale presets applies on restart.

On the first launch after a driver update or host rebuild, the runtime compiles the game's shader library locally with an on-screen progress bar. Later launches reuse the cached pipelines and boot straight into the game.

## Troubleshooting

- **`/dev/udmabuf refused ...`:** grant your user access to `/dev/udmabuf` with a udev rule or membership in `kvm` or `render`.
- **`playing without FSR`:** `private-game/fsr-sdk/` is missing or incomplete, or the GPU lacks required FSR features. The game continues at native resolution.
- **Shader cache rebuilds after updating:** preparation keys on the host binary, `romfs.bin`, and Vulkan driver pipeline key. Clearing `build/profile-blood/shaders/` forces a clean pre-compile without touching saves.
- **Low headless `mclk` warning:** `zelda verdict` warns when median GPU memory clock sits below 900 MHz during a run so clock-floor quirks do not silently skew comparisons.

## Contributing

Pull requests that change the runtime, renderer, shader compiler, or guest compiler must commit an updated [PERF-REPORT.md](PERF-REPORT.md) from a clean unprobed benchmark run:

```sh
zelda bench --static && zelda report
```

Inspect the run's `window-*.webp` screenshots before opening the PR, run `~/.blood/bin/blood check --all-errors` plus tests for any touched package, and keep `private-game/`, `build/`, raw `perf.data`, and shader hashes out of Git.

## Agent skills

Project skills for runtime performance, frame-waste hunting, GPU dataflow, concurrency overlap, proof retention, recompiled code shaping, the Blood guest compiler, and visual debugging live under [`.agents/skills/`](.agents/skills/).

## Acknowledgements

- **[Kirikae](https://github.com/Cor3Duo/kirikae)** for ARM64 scalar decoding foundations adapted in [guest_lift/](guest_lift/).
- **[Echora](https://github.com/Mars7x/echora)** for reachable-instruction discovery and call-summary ideas in [guest_lift/](guest_lift/), and Mesa-derived float multiply and FMA patterns in the shader compiler.
- **[DKB Recomp](https://github.com/Lucas-blip-png/dkb-pc-recomp)**, **LAS Recomp**, **MacNativeGames**, and **TotK Recomp** for early bring-up reference alongside adapted texture layout, ASTC decoding, audio effects, Horizon IPC framing, and guest layout helpers.
- **Ryujinx** for audio DSP effects lineage and shader metadata reference.
- **deko3d**, **[Mesa](https://mesa3d.org)** RADV and NAK, **[QEMU](https://www.qemu.org)** for zero-key QARMA5 pointer authentication, **[SDL](https://libsdl.org)** for Switch HD rumble amplitude encoding, and **[DuIslingr/ffx-vk-linux](https://github.com/DuIslingr/ffx-vk-linux)** for the Linux FidelityFX Vulkan bridge.
- **[Blood](https://github.com/anomalyco/blood)** and **LLVM 23** for the language, host runtime, Vulkan renderer, and native guest compiler.

## Licensing

The combined host runtime and renderer are licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE) for the full licence text and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for the component attribution map, upstream MIT, LGPL-2.1, zlib, and Apache-2.0 notices, and external dependency terms.
