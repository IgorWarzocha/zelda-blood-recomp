# Third-party notices

| Component | Source | Licence |
| --- | --- | --- |
| Zero-key QARMA5 in `src/pauth.rs` | QEMU v9.2.0, `target/arm/tcg/pauth_helper.c`, commit `ae35f033b874c627d81d51070187fbf55f0bf1a7`, via `zelda-pc/runtime/pauth.c` | LGPL-2.1-or-later, Copyright (c) 2019 Linaro, Ltd. |
| CPU ABI and instruction helpers in `native/include/cpu.h` and `native/include/simd*.h` | LAS Recomp at `da35b83a9611d046a9a681aae668d7085954d37f`, adapted by DKB Recomp | MIT, Copyright (c) 2026 Peiikai |
| Guest-code frontend and helpers in `codegen` | The same LAS Recomp and DKB Recomp snapshots | MIT attribution retained, with the fork distributed under GPL-3.0-or-later |

The original QEMU licence notice is retained in `src/pauth.rs`. The full
LGPL version 2.1 text is included in `LICENSE-LGPL-2.1`; the adaptation retains
its LGPL-2.1-or-later terms.

The bundled headers and `guest_jump.h` are adapted from the DKB Recomp snapshot
at `597b0f9e29ac18d91a707928076a9f0aa88eb06f`. The original hashes are recorded
in `native/include/sources.json`. The LAS Recomp licence is included alongside
them. These files contain no generated game code.

The frontend's source hashes are in `codegen/sources.json`. Its LAS Recomp
licence is in `codegen/LICENSE-LAS-Recomp`. The original DKB Recomp licence is
retained as this project's root `LICENSE`, matching the host crate's declared
GPL-3.0-or-later licence.
