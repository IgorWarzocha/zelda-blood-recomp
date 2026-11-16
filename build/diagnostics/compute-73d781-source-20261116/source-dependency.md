# Compute 73d781 executed pointer dependency

The current source analysis retains the exact dependency needed by the executed
read at **+0x740**. No Ampere provenance repair is demonstrated at this boundary.

| Source instruction | Operation | Exact dependency |
| --- | --- | --- |
| +0x660 | Load 64 bits into UR4/UR5 | C0[0x60] |
| +0x6e0 | Load 64 bits into R2/R3 | [UR4:UR5 + 8] |
| +0x740 | Load 128 bits into R24..R27 | [R2:R3 + 16] |

All three instructions are unconditionally predicated. The analyzer records
C0[0x60], pointer path [8], READ access, exact leaf displacement 16 and extent
16 bytes for the +0x740 consumer. The 4-byte fault report is consistent with the
emitter's scalar-component fallback for a vector that cannot find a complete
admitted span.

The immutable fault context gives C0[0x60] = 0x1af9b6580. The critical pointer
operand is therefore **0x1af9b6588**. The power-of-two sampled unavailable read at
0x1af9b6590 is the adjacent +16 pointer; it must not be substituted for the
critical +8 dependency. Both addresses lie within the admitted 64-byte metadata
allocation. No pointed-to value was invented.

## Old and new products

Run 7 source `6949a14a` and run 8 source `6c9dbb86` both report the prepared
executable fingerprint:

`5dbaa131df64935e1d1bb077f97fe4d8f1f301b52932e0ae305fef9e8cf1b2a0`

The current cache record `54e9cc66dbf089a7278524fba11a2c402c472a1fc49a854fb574e1c565bb5527` was authenticated and decompressed
without compiling. It contains **90,008 SPIR-V words**, SHA-256
`5b098bfaa8781733abfeb702db98285c752c8b64a96b68da8db40616e4f3fa06`. Recomputing the fingerprint over these words, ABI and
stage matches both installation receipts.

This source has only two direct C0 sampled-image operands, at instructions
+0x330 and +0x340. It has no register image operand or recovered-handle fact, so
the newly added register-handle tracker is disabled. The only Ampere changes
between the run revisions are that tracking series; the native global-memory
emitter was unchanged.

These installation receipts demonstrate prepared-product equality. They do not
alone prove equal executed resource state, queued ownership or control flow in
both runs. The runtime admission investigation owns that comparison.

## Validation scope

One authenticated original source was inspected using the existing analyzer:
exit 0, 93.175 ms, dispatch [8,1,1], local size [128,1,1].
The child limits were 55 seconds, 1 GiB address space and 16 MiB per output file.
The companion JSON retains complete identities and the exact analysis result.

Full analyzer output and raw captured source remain private in the diagnostics
directory. No compiler, build, GPU run, debugger, or runtime code edit was used.
Other source roots remain unresolved; this receipt proves the +0x740 dependency,
not complete shader resource coverage.
