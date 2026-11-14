# FSR provider provenance

The Rust FSR 4.1.1 INT8 provider adapts the Vulkan provider in
[Bloodborne PC](https://github.com/deadinside28/bloodborne_pc) at
`8185b88d80573fa300595d5c54450183b4109935`,
`gpu/upscale/fsr411/fsr411.cpp` and `.h`.

Copyright 2026 bbport contributors.
The original provider is licensed under GPL-2.0-or-later.

The adaptation came through DKB Recomp's Zelda bring-up sources,
`runtime/vk_fsr411.cpp` and `.h`. The recorded DKB snapshot is
`597b0f9e29ac18d91a707928076a9f0aa88eb06f`. The original provider's dispatch
sequence, tensor layouts and constants underpin this Rust port. Renderer-device
attachment and GPU temporal-data handling are maintained in this repository.
The combined Rust provider is distributed under GPL-3.0-or-later, using the
original provider's later-version permission. The GPL version 3 text is in the
repository's root `LICENSE`.

## External FSR assets

AMD FidelityFX Super Resolution supplies the technology used by this provider.
The provider loads external shader passes and model initialisation data at
runtime. No AMD DLL, captured FSR shader bundle or model weights are included
in this source repository.

The provider's source licence does not grant redistribution rights over those
external assets. Their provenance and applicable terms must be established
separately before distributing them. Locally supplied assets are not part of
the project's source release.
