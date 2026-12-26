# Third-party notices

| Component | Source | Licence |
| --- | --- | --- |
| Zero-key QARMA5 in `blood/lifted/src/pacga.blood` (formerly `compiled-guest/src/pauth.rs`) | QEMU v9.2.0, `target/arm/tcg/pauth_helper.c`, commit `ae35f033b874c627d81d51070187fbf55f0bf1a7`, via `zelda-pc/runtime/pauth.c` | LGPL-2.1-or-later, Copyright (c) 2019 Linaro, Ltd. |
| CPU ABI and ARM64 runtime helpers in `blood/cpu/`, `blood/cpu_fp/`, `blood/cpu_crypto/`, `blood/cpu_runtime/`, `blood/guest_bridge/`, and `lifter/src/cpu_abi.rs` | LAS Recomp at `da35b83a9611d046a9a681aae668d7085954d37f`, adapted by DKB Recomp | MIT, Copyright (c) 2026 Peiikai |
| Guest-code frontend and helpers in `compiled-guest/codegen` | The same LAS Recomp and DKB Recomp snapshots | MIT attribution retained, with the fork distributed under GPL-3.0-or-later |

The original QEMU licence notice and modification dates are retained in
`blood/lifted/src/pacga.blood`. The full LGPL version 2.1 text is included in
`compiled-guest/LICENSE-LGPL-2.1`; the adaptation retains its LGPL-2.1-or-later
terms.

The frontend's upstream provenance hashes are recorded in
`compiled-guest/codegen/sources.json` (historical upstream provenance; several
removed helper scripts are no longer present in the current tree). Its LAS
Recomp licence is in `compiled-guest/codegen/LICENSE-LAS-Recomp`. The original
DKB Recomp licence is retained as this project's root `LICENSE`, matching the
host's declared GPL-3.0-or-later licence.
