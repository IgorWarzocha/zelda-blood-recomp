# Native call state retention

Selective native calls reuse the original complete call-graph effects and the
continuation's existing register liveness. A successful leaf call reloads only
callee-written fields that can be read or republished before a definite
overwrite. A suspended caller whose descendant entered the host uses the same
continuation proof when reacquiring state. Procedures and other control without
that proof retain the complete reload.

This changes state transfer, not execution admission. Stop state, scheduling
deadline, original overrides and ordinary dispatch still govern every call.
Any fallback publishes the current caller before entering the host.

## Suspension ownership

Each live caller owns one stack slot for its suspended fields. Two masks identify
the original eight-byte Cpu fields, followed by their values in ascending field
order. Each field therefore needs one value store instead of rebuilding an
offset and value pair. The slot reserves `32 + 8 * field_count` bytes rather than
`24 + 16 * field_count`. This is the generated format for the current 1024-byte
Cpu ABI. Native objects are regenerated together after this change: strict
`--reuse-native-emission` admission hashes every source file under the lifter,
Cpu, guest-fn and layout crates, along with their manifests and Cargo.lock.
`native_emission.py::retain` rejects a source mismatch before retaining any
module, and requires the complete original module inventory. Both suspension
writers and ancestor publishers are emitted by that same compiler into the
native cores; the bridge does not provide an independently rebuilt publisher.

The mixed migration recipe's `--reuse-execution-objects` also rejects changed,
deleted or new execution sources under the lifter boundary. Profile ordering
relinks the exact admitted native objects and verifies their hashes, source
maps and compiler identity. It cannot introduce a previous frame format into a
fresh emission. These existing source and object identities enforce the format
change without an additional runtime version check on each native call.

The first descendant fallback publishes each previously unpublished ancestor,
in the original youngest-to-oldest order. Mask words and trailing-bit selection
preserve ascending field order within a frame, including independent vector
halves. Publication sets that suspension's escaped flag. Subsequent fallbacks
leave its saved values alone because Cpu memory is now authoritative and host
overrides may have changed it. Returning to the caller reacquires live state.
The next suspension resets the slot and its publication flag.

## Checklist boundary

This pass removes work in Echora's ongoing hot-native-execution scope, including
native decompression routines that use these general call paths. It does not
replace the guest Zstd implementation. The host-substitution row still needs
the private original-call captures and original instruction contract for partial
error writes, guest stack stores, all caller-visible registers and flags, and
overlapping literal and dictionary copies. A successful standard decoder alone
would not preserve that boundary.

Hot text ordering and huge-page backing already have paired products and exact
admission in [native text layout](rust-native-text-layout.md). Their remaining
qualification needs original scene coverage, instruction-fetch counters and
actual backing on the desktop. No such measurement is claimed by this pass.

Cloud validation uses Rust and Cargo 1.100.0 with
`cargo check -p lifter --features native --bins --locked`, formatting and diff
checks. The changed emitter still needs a newly emitted original guest product
and the user's desktop run. No synthetic inputs or game runs are used here.
