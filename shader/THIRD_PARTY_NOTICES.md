# Shader compiler sources

The shader layer and direct `ampere-spirv` compiler are distributed under
GPL-3.0-or-later. The licence is in the repository root. They retain inherited
interfaces and upstream compiler mechanisms, not a claim of wholly original
implementation.

The source-control layout, descriptor format numbers, task and mesh identity,
and original-source persistence contracts were adapted from the DKB Recomp
shader integration at `597b0f9e29ac18d91a707928076a9f0aa88eb06f`
([Lucas-blip-png/dkb-pc-recomp](https://github.com/Lucas-blip-png/dkb-pc-recomp)).
That integration included MacNativeGames and Ryujinx interfaces. Their numeric
ABI remains where shared native metadata consumers require it. The Eglantine
lowerer, Ryujinx source bundle, translator patches and NativeAOT adapter are no
longer included or linked.

Native DNZ multiply and fused multiply-add emission incorporates the Mesa
`fmulz` and `ffmaz` shapes used by
[Echora](https://github.com/Mars7x/echora), including commits
`f69c908114888cf448f8bd135e92a6f419587cf6` and `7fa48711`.
Echora is GPL-3.0-or-later. The native execution-mode eligibility and
instruction-local FTZ handling are maintained here. These mechanisms build on
Mesa NIR and NAK semantics. Mesa is MIT-licensed, with copyright held by its
contributors, including Collabora, Ltd.

SPIRV-Tools supplies optimisation and Vulkan-target validation through its
maintained public API. It remains an external build and runtime dependency
under the Apache License 2.0.

`rspirv2` and `rspirv2-types` (`0.2.0+sdk-1.4.363`) are used by `ampere-spirv`
for SPIR-V encoding and types. They remain external crates under
`MIT OR Apache-2.0` and are not relicensed by this tree.

No game code, shader dump or proprietary game asset is part of this source tree.

## Retained interface attribution

The inherited metadata ABI retains the following MIT notices.

Copyright (c) 2026 jhaizhou

Copyright (c) Ryujinx Team and Contributors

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
