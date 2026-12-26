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

The renderer uses AMD's official FidelityFX SDK 2.4 Vulkan provider through the unmodified [ffx-vk-linux](https://github.com/DuIslingr/ffx-vk-linux) bridge at `e1d5a415ed78dd5db7c6d00258d06acccb424307`. The generated Rust FFI (`fsr/src/sdk/abi.rs`, produced by `fsr/sdk/generate-bindings.sh`) uses the bridge's MIT-licensed declarations and bundled MIT-licensed AMD FidelityFX SDK 2.4 public Vulkan headers (`ffx_api.h`, `ffx_api_vk.h`, `ffx_upscale.h`).

No AMD DLL, captured shader bundle or model weights are distributed here. Obtain the signed AMD SDK 2.4 binaries and the bridge separately under their respective licences. Note that AMD's SDK 2.4.0 licence distinguishes MIT-licensed public headers from separately restricted binary components.

### ffx-vk-linux MIT Licence

MIT License

Copyright (c) 2026 DuIslingr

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

### AMD FidelityFX SDK 2.4 Public Header MIT Licence

MIT License

Copyright (c) 2026 Advanced Micro Devices, Inc. All rights reserved.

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
