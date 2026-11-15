# Third-party notices

`src/native/a64` adapts the scalar decoder, IR and operation descriptions from
Kirikae `crates/a64/src/{bits,ir,lift,ops}.rs`. The native integer, immediate,
expression and object lowering and SSA register cache adapt `crates/recomp/src/clif.rs`. The word
reader adapts `crates/recomp/src/discover.rs`.

Source: https://github.com/Cor3Duo/kirikae at
`304a1093114f9ddbe268897e2ddb5576676d9b11`.
Copyright (c) 2026 The Kirikae authors. Used under MIT, reproduced in
`LICENSE-Kirikae`. The imported scalar decoder is split by instruction class.
Its runtime memory translation, CPU layout, helper ABI and scheduler are not
imported. Native lowering uses this project's `cpu::Cpu` offsets and `GuestFn`
calling convention. Unsupported complete entries remain on the baseline.

`src/native/discover.rs` adapts the reachable-instruction worklist from Echora
`crates/echora-lift/src/codegen.rs` at
`16a34a6ecc027faafc7b653a3ab115e437d0ec5a`, under GPL-3.0-or-later.
Its decoder and runtime ABI are not imported.

Echora source: https://github.com/Mars7x/echora

`src/native/call_graph.rs` and the transitive register effects in
`src/native/leaf.rs` adapt Echora's closed acyclic call-summary mechanism from
`ebb8c312e231ea7d105683e7f191ce575e0cd725` and its return-only boundary fix
`b6c615b71a7142dac9032da6a1a9f6767eee44d1` (GPL-3.0-or-later). The native
stack-owned publication chain, admission fallback and private core ABI are
local implementations; Echora's Core and early-return protocol are not used.

The combined crate is GPL-3.0-or-later under the repository's `LICENSE`.
No game instructions or derived outputs are included here.
