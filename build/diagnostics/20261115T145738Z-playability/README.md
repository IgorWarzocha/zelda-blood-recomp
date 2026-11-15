# Playability improvements: server validation

These four independent crate changes share canonical base `699055a3801bc722d0738c0ac0a77ee46e9da655`.
The combined branch retains every source commit as an ancestor. `publication.json` records those commits and the SHA256 of every changed file.

## Changes

- **host:** Share the filesystem owner for positional reads and read-only metadata queries. Keep mutation, cursor advancement and descriptor lifetime protected by exclusive access. [Source commit](https://github.com/IgorWarzocha/zelda-rust-recomp/commit/3135bf45d92605b7ac0b93e0e4457d0d146c5abb).
- **kernel:** Sort each condvar broadcast once, retain creation-ordered donor membership and avoid temporary collections for single-recipient scheduling while preserving fresh native owner reads and wake transitions. [Source commit](https://github.com/IgorWarzocha/zelda-rust-recomp/commit/55e1a9a694b8f70c2587a74d17d0fe9ccafedf87).
- **lifter:** Lower scalar acquire/release memory operations, compare exchanges and supported TLS system registers directly through Cranelift. Include a bounded comparison using original private game regions. [Source commit](https://github.com/IgorWarzocha/zelda-rust-recomp/commit/7cb02b28f77c023bba40da8befcca67251beaad5).
- **vk:** Consume proven canonical descriptor arrays directly, retain immutable heap plans and null encodings, and avoid repeated heap binds within an unchanged draw state. [Source commit](https://github.com/IgorWarzocha/zelda-rust-recomp/commit/e5c10e2c1383704810c2632a7f3ae2f89ed03bea).

## Build

The combined release build of `host`, `prepare-shaders` and the native-feature `native-object` completed on `igor-server` with exit code 0 and no Rust warnings. The baseline native compiler also built successfully with no warnings. Exact commands, resource scopes, elapsed wall times and raw output are in the result JSON and log files.

Both builds used isolated temporary source, Cargo and target directories. Builds were limited to two CPU cores, 6 GiB MemoryHigh, 8 GiB MemoryMax and no swap. Existing offline preparation was active, so these wall times are build records, not performance comparisons.

The later server source revision adds only the real-input comparison script and its documentation. Its runtime Rust sources are identical to those used for the recorded combined build. Every final changed source file matches the server's SHA256 manifest.

## Existing game-code coverage

The bounded comparison scanned all 286,338 original spans and selected 64 complete regions containing the newly supported atomic or TLS encodings. It retained original instruction bytes, addresses and region boundaries. The baseline admitted 0 selected regions and the candidate admitted 18. ELF architecture, object type, function symbols and entry/report counts were checked.

Those 18 newly compiled regions contain 1,370 instructions, including 14 atomic loads, 5 atomic stores, 15 compare exchanges, 3 TLS reads and 1 TLS write. The selection deliberately targets the added encodings. It does not estimate whole-game coverage. With zero admitted baseline regions in this selection, zero regressions is not evidence about previously supported regions.

The comparison has one shared 60-second budget for selection, both compiles and object inspection. The command and aggregate `native-coverage/summary.json` are retained here. Private game inputs, generated objects, entry inventories and per-region output remain private.

## Activation and acceptance

Rebuild the mixed native guest library with the updated `native-object` compiler and retain the previous inventory through `--native-retain-entries`. Rebuild affected baseline chunks with the normal weak/noinline routing header. Rebuilding only the Rust host does not replace the existing native guest library.

No emitted game code was executed in this comparison. No game run, frame-rate gain, loading-time gain or forest-playability claim is made. The integrating owner retains the combined movie/menu/forest acceptance run. Current canonical publication faults and shader preparation work remain under their existing owners.
