# FSR bridge third-party notices

`blood/fsr_sys/csrc/fsr_shim.c` loads AMD's official FidelityFX SDK 2.4 Vulkan
provider through the [ffx-vk-linux](https://github.com/DuIslingr/ffx-vk-linux)
bridge (`e1d5a415ed78dd5db7c6d00258d06acccb424307`). Its C ABI struct and API
declarations are adapted from the bridge's MIT-licensed declarations and the
MIT-licensed AMD FidelityFX SDK 2.4 Vulkan headers (`ffx_api.h`,
`ffx_api_vk.h`, `ffx_upscale.h`).

No AMD FidelityFX SDK DLLs, prebuilt libraries, shader bundles or model weights
are distributed in this repository. Users who enable FSR obtain the signed
AMD FidelityFX SDK 2.4 binaries and the `ffx-vk-linux` bridge separately under
their respective licences. Note that AMD's SDK licence distinguishes its
MIT-licensed public headers from separately restricted binary components.

## ffx-vk-linux MIT Licence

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

## AMD FidelityFX SDK 2.4 Public Header MIT Licence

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
