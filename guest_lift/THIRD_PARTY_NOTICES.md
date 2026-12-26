# Third-party notices

`src/decode*.blood`, `src/bits.blood`, and `src/ir.blood` adapt the scalar
decoder, IR, and operation descriptions from Kirikae
`crates/a64/src/{bits,ir,lift,ops}.rs`. The word reader adapts
`crates/recomp/src/discover.rs`.

Source: https://github.com/Cor3Duo/kirikae at
`304a1093114f9ddbe268897e2ddb5576676d9b11`.
Copyright (c) 2026 The Kirikae authors. Used under MIT, reproduced in
`LICENSE-Kirikae`. The imported scalar decoder is split by instruction class.
Its runtime memory translation, CPU layout, helper ABI and scheduler are not
imported. Lowering uses this project's `cpu` layout and `cpu_runtime` ABI.

`src/region_discover.blood` adapts the reachable-instruction worklist from
Echora `crates/echora-lift/src/codegen.rs` at
`16a34a6ecc027faafc7b653a3ab115e437d0ec5a`, under GPL-3.0-or-later.
Its decoder and runtime ABI are not imported.

Echora source: https://github.com/Mars7x/echora

`src/call_graph.blood` and transitive register effects adapt Echora's closed
acyclic call-summary mechanism from `ebb8c312e231ea7d105683e7f191ce575e0cd725`
and its return-only boundary fix `b6c615b71a7142dac9032da6a1a9f6767eee44d1`
(GPL-3.0-or-later).

The combined package is GPL-3.0-or-later under the repository's `LICENSE`.
No game instructions or derived outputs are included here.
