# Dense publication: cold and warm qualification

The first warm run of `09121f92` measured **2.033197573 FPS**. Its FPS and later CPU windows contain no native compiler work. This is close to the prior 2.014465882 FPS and below the pinned 2.242942398 FPS baseline, but the new runs used a different Rust toolchain. They do not isolate a runtime-source effect. The user subsequently confirmed that Rust1.100 is the required project version. The old1.99 comparisons below remain historical diagnostics. The required-version warm baseline is now pinned in `rust1100-warm-pair.md`; it supersedes these cross-toolchain ratios for acceptance.

## Runs and exact clocks

Both new runs used the same clean source `09121f92370164e15f92fd5c23931857a911b7d0` and the same host SHA256 `9cc7970ebecda9a2c75eb69ce2c279ad598280807648f9da184816d38c0e83ef`. Both exited0 without escalation. The native guest SHA256 remains `7d58669d0b430a7210ab2c3b5870000d3f2fe1d362d0edd4ca56bf3ab18b03f7`. No causal capture or GPU operation profiling was active. CPU sampling starts after the FPS window. Root owns the separate scene and power-policy observations.

| Run | Selected displayed endpoints | Frames / seconds | FPS | Native compilation in FPS window |
| --- | --- | --- | ---: | --- |
| Cold `054158.005385Z` | 3291 at308655411043ns to3342 at337437495964ns | 51 /28.782084921 | 1.771935568253 | Present,20 log markers and11 overlapping jobs |
| Warm `055557.919588Z` | 3370 at134863382789ns to3429 at163881713704ns | 59 /29.018330915 | 2.033197573383 | None |

The timestamp columns are each process's private present clock. The new startup bridge bounds its monotonic offset. Cold offset:115201569705579 to115201569712529ns, width6,950ns. Warm offset:116010498416771 to116010498423361ns, width6,590ns. The actual third-A releases were115432443482505ns and116067588909881ns respectively.

For each new run, selection at the actual release plus77 to107seconds is stable throughout the bridge's complete uncertainty interval. The old nominal rule using runner input elapsed happens to choose the same endpoints. Thus endpoint duration is exact, and the new selection is clock-qualified. The older baseline and prior run lack this bridge and keep the nominal qualification from `paired-no-causal-normal.md`.

Warm selected monotonic endpoint bounds are116145361799560 to116145361806150ns and116174380130475 to116174380137065ns. CPU sampling is116178842587318 to116198851720241ns. This later20.009132923-second sample cannot describe the earlier FPS interval's exact CPU distribution.

## Cold contamination and the toolchain cause

The cold run logged1,331 compiler starts,1,330 completions and one final start without a completion before shutdown. Twenty compile log rows occur between the selected FPS endpoints. Eleven job lifetimes intersect those endpoint log positions. Fifteen rows lie between the enclosed CPU-window present endpoints, so both measurements are demonstrably contaminated. The job rows do not carry monotonic timestamps, and these counts must not be presented as exact time overlap durations.

The warm repeat logged only two jobs, both successfully completed. The last completion is game.err line9458, between present observations at66.528686796 and67.538557452seconds. The FPS selection begins at134.090489815seconds in the qualified private clock, and no compiler job remains open. There are zero compiler rows throughout the FPS and later CPU windows.

The cold and warm run IDs contain compiler identity `024094073f96ac29accef77d222c4fd19f1431ec57160fc913d75c71c99cc853`. The previous ordinary candidate used `cf8c269b642ec90d6f36bfd24426eddece9291ffe2ea4e756d161eab64facc07`. This was not caused by hashing NVN publication code. `shader/native_identity.rs` hashes selected emission/ABI source, optimizer tools, `rustc --version --verbose` and the target. Git shows no emission-source change in `ampere-spirv`, `shader` or `Cargo.lock` between71e1bcd7 and09121f92.

The retained old ELF identifies Rust1.99.1 from Arch and LLD23.1.3. The new retained ELF identifies Rust1.100.0 and LLD23.1.5. Root confirmed that the old foreground shell selected `/usr/bin/rustc` and `/usr/bin/cargo`, while the new retained job's login shell prepended `~/.cargo/bin`. The deliberate rustc identity input therefore changed, reopening the artifact cache. The warm repeat proves reuse under the new identity, but it does not remove the host-code-generation difference from the old baseline comparison.

Whole-run cgroup peaks were16,320,098,304bytes cold and15,831,269,376bytes warm. Both report zero swap peak, memory-high events and OOM events. These aggregate run peaks cannot establish FPS-window retained working-set equality. The direct compile overlap already made the warm repeat necessary.

## Recording-worker evidence

The offline CPU owner used the supported libunwind decoder and each retained ELF. All worker samples have recovered callers. Source callsites were resolved from the retained ELF with its executable PT_LOAD bias, without relying on the current rebuilt binary.

| Inclusive worker scope | Prior Rust1.99.1 run | Warm Rust1.100.0 run |
| --- | ---: | ---: |
| All recording workers | 1,061 | 910 |
| `Publication::packet` | 824 | 697 |
| `Source::seal` | 113 | 103 |
| Windows binding | 339 | 215 |
| Constant-bank binding | 153 | 161 |
| Current native material | 71 | 97 |
| Dense root publication | 64 | 21 |
| Hint binding | 18 | 14 |
| Packet mapping-proof capture callsite | 28 | 31 |
| Identity capture | 20 | 19 |
| Old packet release | 27 | 26 |

Directory partitioning is nested in Windows and changes from113 to12samples. The observed reductions align with the replaced directory and dense-root mechanisms. They are sampled counts under different host toolchains, not an isolated causal estimate or a recovered FPS claim. The original baseline has751worker samples and504samples under old `PacketInputs::materialize`, so meaningful publication overhead remains.

The next source assessment should use these actual boundaries and consider removing optional work whose ownership cost exceeds reuse. This receipt adds no runtime change and proposes no new cache or budget increase. The JSON contains the bounded endpoints, hashes, compile counts, synchronization and comparison ratios. Raw executable PCs, callchains and game bytes remain private.
