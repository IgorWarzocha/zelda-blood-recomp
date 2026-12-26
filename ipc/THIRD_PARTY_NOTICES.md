# IPC provenance

HIPC descriptors, CMIF/TIPC framing and session/domain control semantics in
`decode.rs`, `encode.rs`, `control.rs` and `dispatch.rs`, together with `nn::fs`
result codes and handle spaces in `fs/src/{result,handle,entry,mode}.rs`, are
adapted from MacNativeGames `games/totk/runtime/ipc.c`, `ipc.h` and `fs.h` at
`b75be8cfa704df3701e86130c8ced268e79d6b11` (MIT, Copyright (c) 2026
MacNativeGames contributors), through the read-only Zelda C runtime reference.
That reference's TotK Recomp base is `valentderah/totk-pc-recomp` at `f469c5a`
(MIT, Copyright (c) 2026 Valiantsin Dzerakh). The MIT terms are in `LICENSE-MIT`.

No GPL renderer or shader code is included in this crate's transport work.
