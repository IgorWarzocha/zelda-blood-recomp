# Native call state retention

Selective native calls reuse the original complete call-graph effects and the
continuation's existing register liveness. A successful leaf call reloads only
callee-written fields that can be read or republished before a definite
overwrite. A suspended caller whose descendant entered the host uses the same
continuation proof when reacquiring state. Procedures and other control without
that proof retain the complete reload.

State transfer does not change execution admission. Stop state, scheduling
deadline, original overrides and ordinary dispatch still govern every call.
Any fallback publishes the current caller before entering the host.

## Suspension ownership

Each live caller owns one stack slot for its suspended fields. Two masks identify
the original eight-byte Cpu fields, followed by their values in ascending field
order. The slot reserves `32 + 8 * field_count` bytes for the 1024-byte Cpu
ABI. Native objects with a different suspension format cannot mix: strict
`--reuse-native-emission` admission hashes every source file under the lifter,
Cpu, guest-fn and layout crates, along with their manifests and Cargo.lock.
`native_emission.py::retain` rejects a source mismatch before retaining any
module, and requires the complete original module inventory. Both suspension
writers and ancestor publishers are emitted by that same compiler into the
native cores; the bridge does not provide an independently rebuilt publisher.

The mixed migration recipe's `--reuse-execution-objects` also rejects changed,
deleted or new execution sources under the lifter boundary. Profile ordering
relinks the exact admitted native objects and verifies their hashes, source
maps and compiler identity. These checks enforce the shared frame format
without a runtime version check on each native call.

The first descendant fallback publishes each previously unpublished ancestor,
in the original youngest-to-oldest order. Mask words and trailing-bit selection
preserve ascending field order within a frame, including independent vector
halves. Publication sets that suspension's escaped flag. Subsequent fallbacks
leave its saved values alone because Cpu memory is now authoritative and host
overrides may have changed it. Returning to the caller reacquires live state.
The next suspension resets the slot and its publication flag.

Guest decompression uses the same call path. Any host substitution must satisfy
the separate [original Zstd call contract](zstd-original-call-capture.md).
