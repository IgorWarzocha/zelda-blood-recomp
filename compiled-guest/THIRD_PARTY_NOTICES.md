# Third-party notices

| Component | Source | Licence |
| --- | --- | --- |
| Zero-key QARMA5 in `compiled-guest/src/pauth.rs` | QEMU v9.2.0, `target/arm/tcg/pauth_helper.c`, commit `ae35f033b874c627d81d51070187fbf55f0bf1a7`, via `zelda-pc/runtime/pauth.c` | LGPL-2.1-or-later, Copyright (c) 2019 Linaro, Ltd. |
| CPU ABI and instruction helpers in `cpu/src/` (`state.rs`, `flags.rs`, `convert.rs`, `fp_*.rs`, `simd*.rs`, `tables.rs`) and `compiled-guest/bridge/` | LAS Recomp at `da35b83a9611d046a9a681aae668d7085954d37f`, adapted by DKB Recomp | MIT, Copyright (c) 2026 Peiikai |
| Guest-code frontend and helpers in `compiled-guest/codegen/` | The same LAS Recomp and DKB Recomp snapshots | MIT attribution retained, with the fork distributed under GPL-3.0-or-later |

The original QEMU licence notice and modification date (`2026-11-10`) are
retained in `compiled-guest/src/pauth.rs`. The full LGPL version 2.1 text is
included in `compiled-guest/LICENSE-LGPL-2.1`; the adaptation retains its
LGPL-2.1-or-later terms.

The frontend's historical upstream provenance hashes are recorded in
`compiled-guest/codegen/sources.json` (removed helper scripts from that import
are no longer present in the current tree). Its LAS Recomp licence is in
`compiled-guest/codegen/LICENSE-LAS-Recomp`. The original DKB Recomp licence is
retained as this project's root `LICENSE`, matching the host crate's declared
GPL-3.0-or-later licence.
