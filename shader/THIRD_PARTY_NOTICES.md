# Shader compiler sources

`vendor/sources.json` records the provenance and SHA-256 of every vendored
source and licence file. The build validates that snapshot before preparing
its disposable, patched translator source.

## Eglantine Ampere lowering

`vendor/eglantine` contains the header-only lowering code from the Lichii
Eglantine fork at `8813b44794fd3bd1833165f9f8802925a09e3861`.
Copyright 2026 Eden Emulator Project. GPL-3.0-or-later. The licence is in
`vendor/eglantine/COPYING`.

This snapshot retains the working DKB Recomp fork's capture guards, register
pressure corrections and instruction lowering changes. It was taken from
`Lucas-blip-png/dkb-pc-recomp` at `597b0f9e29ac18d91a707928076a9f0aa88eb06f`,
including its staged `lower_to_maxwell.h` and `register_pressure.h` corrections.
The manifest identifies the exact bytes, rather than claiming pristine upstream
files. `common/common_types.h` is that fork's fixed-width type shim.

The encoding reference is Mesa NAK's `sm70_encode.rs`, MIT, Copyright 2022
Collabora, Ltd. Its attribution remains in the source.

The linked host contains GPL-3.0-or-later code. Its distribution must comply
with those terms. This dependency is not a permissively licensed replacement
for the upstream compiler.

## Ryujinx shader translator

`vendor/ryujinx` is the unmodified Ryujinx 1.3.2 subset containing
`Ryujinx.Graphics.Shader`, `Ryujinx.Common` and `Spv.Generator`. It comes from
MacNativeGames at `b75be8cfa704df3701e86130c8ced268e79d6b11`, through the same
DKB Recomp source snapshot. MIT. Copyright and licence notices are retained
in `vendor/ryujinx/LICENSE.txt` and the component sources.

`tools/xlate/Program.cs` and its project were adapted from MacNativeGames by
DKB Recomp. The MIT licence, Copyright 2026 jhaizhou, is in
`tools/xlate/LICENSE`. The 49 translator patches are retained as build inputs.
They are applied only to the copy under the build output directory.

No game code, shader dump or proprietary game asset is part of this bundle.
