# Indirect compute: source-owned driver header reads

Echora transfer progress: **GPU-written inputs** and **Exact transfers**. Neither item is complete.

The indirect dispatch always consumes the original resident 12-byte argument binding in device order. Previously, ordinary compute C0 materialization also allocated a private bank and copied all three group dimensions into C0 bytes 4..16 before each dispatch, even when no shader instruction could consume those words. The existing TileResolve scene exception is preserved.

The immutable source analysis now records a three-bit may-read mask for the original compute C0 group words. All original instructions, including vector and partial constant accesses, contribute overlapping words; indexed or unbounded C0 access conservatively retains the entire header. Logical driver-patch facts remain unchanged for CPU-side resource selection. No shader lowering or descriptor ABI changes.

When the mask is zero, the physical patch is omitted and the normal immutable bank publication and packet-retention path can be used. For a nonzero mask, keep a fresh private bank with its original leases and record a single ordered copy over the required contiguous words. A disjoint X/Z mask uses the whole header rather than introducing a second copy command. The original indirect dispatch binding, validation, queue order and physical hazards remain unchanged. Authenticated scene paths that need the mirror, missing/failed source analysis and configured PASS12/PASS13 snapshot captures retain the previous full mirror.

## Local qualification

- Build the compiler and host; its source identity changes, so the native compiler cache namespace may require regeneration.
- Compare real Forest indirect-dispatch source identities and recorded operations against the baseline; distinguish removed header copies and fresh private bank allocations from generic operand copies. Count packet reuse and physical completions, not only preparation.
- Confirm ordinary and indexed C0 accesses, group counts, shader outputs, and scene-specific diagnostics. With snapshot capture configured, check that its full driver-grid slice remains available even when the trigger file arrives after packet publication.
- Run the agreed Forest/movie/audio/input acceptance route locally. The cloud change has no game, FPS or build qualification.

