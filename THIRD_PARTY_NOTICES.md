# Third-party notices

The combined host runtime and renderer in this repository are licensed under
GPL-3.0-or-later (see [LICENSE](LICENSE)). Rewriting components from C or Rust
into Blood preserves their upstream licences, copyright notices and adaptation
history.

## Component provenance map

| Component | Upstream source | Licence & notice |
| --- | --- | --- |
| `blood/audio/src/{reverb,effects}.blood` | Ryujinx.Audio via MacNativeGames `audio_effects.c` / `audio_reverb.c` (`b75be8c`) and `zelda-pc` (`597b0f9e29ac`) | MIT, Copyright (c) Ryujinx Team and Contributors; Copyright (c) 2026 MacNativeGames contributors ([blood/audio/LICENSE-MIT](blood/audio/LICENSE-MIT)) |
| `blood/lifted/src/pacga.blood` | QEMU v9.2.0 `target/arm/tcg/pauth_helper.c` (`ae35f033b874`), adapted 2026-11-10 (Rust) and 2026-12-25 (Blood) | LGPL-2.1-or-later, Copyright (c) 2019 Linaro, Ltd. ([compiled-guest/LICENSE-LGPL-2.1](compiled-guest/LICENSE-LGPL-2.1)) |
| `blood/input/src/rumble.blood` | SDL 3.4 `src/joystick/hidapi/SDL_hidapi_switch.c` amplitude steps (altered); frequency table after dekuNukem `rumble_data_table.md` | zlib, Copyright (C) 1997-2025 Sam Lantinga, contributed by Valve Corporation (full notice in file) |
| `blood/ampere_spirv/src/emit_alu.blood` | Mesa NIR / NAK `fmulz` and `ffmaz` shapes via [Echora](https://github.com/Mars7x/echora) (`f69c9081`, `7fa48711`) | GPL-3.0-or-later (Echora) and MIT (Mesa contributors, including Collabora, Ltd.) |
| `blood/ampere_spirv/src/{compile,spirv,canonical_layout,mesh_info}.blood`, `blood/shader/` | DKB Recomp (`597b0f9e29ac`) metadata ABI, MacNativeGames and Ryujinx interfaces | GPL-3.0-or-later with retained MIT notices below (jhaizhou, Ryujinx Team and Contributors) |
| `blood/gpu/shaders/scene.comp` | Adapted from DKB Recomp (`597b0f9e29ac`) `runtime/shaders/scene_motion.comp` | GPL-3.0-or-later |
| `blood/gpu/shaders/astc_decode.comp` | Altered from LAS Recomp `runtime/nvn/astc.c` (`da35b83a`) via DKB Recomp (`597b0f9e29ac`) | MIT, Copyright (c) 2026 Valiantsin Dzerakh; Copyright (c) 2026 Peiikai ([blood/gpu/shaders/astc.LICENSE](blood/gpu/shaders/astc.LICENSE)) |
| `blood/guest_layout/` | Altered port of `nvn_tex.c` and `vk_formats.c` from deko3d, MacNativeGames and LAS Recomp (`da35b83a`) | zlib and MIT ([blood/guest_layout/LICENSE.layout](blood/guest_layout/LICENSE.layout)) |
| `blood/host/src/message.blood`, `blood/fs/src/result.blood` | HIPC/CMIF/TIPC framing and `nn::fs` codes adapted from MacNativeGames (`b75be8c`) and `totk-pc-recomp` (`f469c5a`) | MIT, Copyright (c) 2026 MacNativeGames contributors; Copyright (c) 2026 Valiantsin Dzerakh ([blood/host/LICENSE-MIT](blood/host/LICENSE-MIT)) |
| `blood/cpu/`, `blood/cpu_fp/`, `blood/cpu_crypto/`, `blood/cpu_runtime/`, `blood/guest_bridge/`, `lifter/src/cpu_abi.rs`, `compiled-guest/codegen/` | CPU state layout, FP tables, ARM64 runtime helpers and guest codegen frontend adapted from LAS Recomp (`da35b83a`) and DKB Recomp (`597b0f9e29ac`) | MIT attribution retained ([compiled-guest/codegen/LICENSE-LAS-Recomp](compiled-guest/codegen/LICENSE-LAS-Recomp), [compiled-guest/THIRD_PARTY_NOTICES.md](compiled-guest/THIRD_PARTY_NOTICES.md)) |
| `blood/fsr_sys/csrc/fsr_shim.c` | FFI declarations adapted from `DuIslingr/ffx-vk-linux` (`e1d5a415`) and AMD FidelityFX SDK 2.4 public Vulkan headers | MIT, Copyright (c) 2026 DuIslingr; Copyright (c) 2026 Advanced Micro Devices, Inc. ([blood/fsr_sys/THIRD_PARTY_NOTICES.md](blood/fsr_sys/THIRD_PARTY_NOTICES.md)) |
| `blood/vulkan_sys/`, `tools/gen_blood_vulkan.py` | Generated from Khronos Vulkan API Registry `vk.xml` (`vulkan-headers 1:1.4.363.0-1`) | Apache-2.0 OR MIT, Copyright 2015-2026 The Khronos Group Inc. ([blood/vulkan_sys/NOTICE](blood/vulkan_sys/NOTICE)) |
| `blood/vma_sys/csrc/vk_mem_alloc.h` | AMD Vulkan Memory Allocator v3.3.0 | MIT, Copyright (c) 2017-2025 Advanced Micro Devices, Inc. (full notice in header) |
| `blood/player/assets/` | Roboto Medium rasterized HUD glyph atlases (regenerable via `tools/bake-hud-font.py`) | Apache-2.0, Copyright 2011 Google Inc. ([blood/player/assets/NOTICE](blood/player/assets/NOTICE), [blood/player/assets/LICENSE-Roboto.txt](blood/player/assets/LICENSE-Roboto.txt)) |
| `lifter/` | Offline ARM64 guest lifter adapted from Kirikae and Echora | MIT ([lifter/LICENSE-Kirikae](lifter/LICENSE-Kirikae), [lifter/THIRD_PARTY_NOTICES.md](lifter/THIRD_PARTY_NOTICES.md)) and GPL-3.0-or-later |

## Retained shader and metadata MIT notices

The inherited shader metadata ABI and Mesa NIR/NAK operation shapes retain the
following MIT permission notices:

Copyright (c) 2026 jhaizhou
Copyright (c) Ryujinx Team and Contributors
Copyright (c) Mesa Contributors (including Collabora, Ltd.)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## External toolchain and system library dependencies

These dependencies are not vendored in this repository and retain their own
licences when installed or linked on the user's system:

- **Blood compiler and runtime (`0.0.23`)** and test-only `verify` (`0.0.23` / `0.0.21`, MIT, Copyright (c) 2026 Anomaly)
- **SDL3** (zlib)
- **SPIRV-Tools** and **shaderc / glslc** (Apache-2.0)
- **FFmpeg (`libavcodec`, `libavutil`)** (LGPL-2.1-or-later / GPL depending on system build, dynamically linked by `blood/media_codecs`)
- **libopus** (BSD-3-Clause, dynamically linked by `blood/media_codecs`)
- **Optional AMD FidelityFX SDK 2.4 + `ffx-vk-linux`** (loaded dynamically at runtime when supplied locally by the user; no AMD binaries are distributed here)
