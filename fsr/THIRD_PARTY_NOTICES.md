# FSR provider provenance

The former Rust FSR 4.1.1 INT8 provider adapted the Vulkan provider in
[Bloodborne PC](https://github.com/deadinside28/bloodborne_pc) at
`8185b88d80573fa300595d5c54450183b4109935`,
`gpu/upscale/fsr411/fsr411.cpp` and `.h`.

Copyright 2026 bbport contributors.
The original provider is licensed under GPL-2.0-or-later.

The adaptation came through DKB Recomp's Zelda bring-up sources,
`runtime/vk_fsr411.cpp` and `.h`. The recorded DKB snapshot is
`597b0f9e29ac18d91a707928076a9f0aa88eb06f`. The original provider's dispatch
sequence, tensor layouts and constants underpinned the removed provider. The experimental GPU constant overlay retains candidate field offsets pending verification against the signed SDK. Renderer-device
attachment and GPU temporal-data handling are maintained in this repository.
The combined Rust provider is distributed under GPL-3.0-or-later, using the
original provider's later-version permission. The GPL version 3 text is in the
repository's root `LICENSE`.

## Current external dependencies

The renderer now uses AMD's official FidelityFX SDK 2.4 Vulkan provider and the external [ffx-vk-linux](https://github.com/DuIslingr/ffx-vk-linux) bridge pinned to revision `e1d5a415ed78dd5db7c6d00258d06acccb424307`. See their upstream licences and terms. The local build patches the bridge's callback calling convention without modifying the upstream checkout. No AMD DLL, captured shader bundle or model weights are distributed by this source repository. Obtain the signed DLLs from AMD's official release separately.
