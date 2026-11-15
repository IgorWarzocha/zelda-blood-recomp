# Gameplay throughput source and server evidence

These four PRs remove recurring work in SVC completion, native guest calls and resident ASTC uploads. The combined source was frozen on canonical base `d9bd122e44dda59eee7d7c1830775516765c94c9`. The server source commit was `de0874d90924bab3969d083d6a724ab76b5c579b`. The source hashes in `publication-manifest.json` identify all 26 published files after server formatting.

| PR | Crate | Published source commit |
|---|---|---|
| [#108](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/108) | `compiled-guest` | `1008bf7e4b786d083b28054a8fd712b9662b7e1c` |
| [#109](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/109) | `lifter` | `fbba2ddc2b99a1798e38e52613c32015c1c27552` |
| [#110](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/110) | `host` | `99aeecc41c5556fba97b0cdf368d7d748abc0575` |
| [#111](https://github.com/IgorWarzocha/zelda-rust-recomp/pull/111) | `vk` | `f477b005aa52696587be3c179a2614d7a783a9f2` |

This combined branch retains the original commit ancestry of all four PRs. It does not publish or replace main. Later main work is outside this frozen build's validation scope.

## Validation

All Rust formatting and builds ran on igor-server in an isolated temporary checkout, Cargo home and target directory. The build scope used the shared `zelda_cpu.slice`, a two-CPU quota, an 8 GiB memory ceiling and no swap. No game inputs, native objects, generated tables or libraries are included here.

- Baseline native compiler release build passed in 60.451 seconds with zero warnings. See `baseline-result.json` and `baseline.log`.
- The combined release build passed in 113.196 seconds with zero warnings. It built `host`, `prepare-shaders`, `native-object` and `native-leaf-inventory`, including the changed Vulkan crate. See `combined-result.json` and `combined.log`.
- The C bridge's `execution.c`, `island.c` and `fiber.c` compiled with the normal production flags plus `-Wall -Wextra -Werror`. See `native-bridge-result.json`. The empty `native-bridge.log` records a clean compiler output. This did not link or execute a complete mixed guest library.
- The original-input inventory and object comparison passed in 1.122 seconds including its scope startup, within its one shared 60-second budget. The original v14 inventory retained all 105,375 native entries in the same order. It found 17,324 leaf entries and 21,752 direct leaf call sites across 11,250 caller entries. See `native-leaf-summary.json`, `comparison-result.json` and `comparison.log`.
- The bounded sample selected 71 whole original caller/callee regions across the three modules. Baseline and candidate exports matched. Both lowered 5,347 instructions and 163 direct-call sites, with the candidate emitting 57 guarded native leaf calls. Candidate ELF relocations referenced the admission helper. The sample deliberately selects eligible pairs and does not measure their dynamic frequency.
- The 17 touched Rust files were formatted on the server. All touched handwritten sources remain below 500 physical lines. The largest is 274 lines. No tests or synthetic workloads were added or run.

The original private inputs and address-bearing object inspection output stayed on the server. Only aggregate comparison results are published. Build duration is validation metadata and is not a compiler speed comparison.

## Relevant captured workload

The analysed `20261115T170555.059500Z-load` capture is already tracked at canonical base d9bd122e. It reports about 42.3 guest FPS on the title, followed by unverified black forest loading. Its first-displayed-present 60-second cost window records 2,195,102 SVC callbacks. Across the boundary reports through roughly 58 seconds it records 320,852,846 native lookup hits. The 32,768 texture-upload sample includes 11,582 ASTC subresources. These establish use of the affected paths, not the savings from these PRs.

The newer `173236` alternate intro capture also shows movie slowdown while live CPU shader and driver compilation remain at zero. It is separate baseline evidence and does not measure this candidate.

## Activation and game acceptance

Merge runtime PR #108 before dependent lifter PR #109. The host and Vulkan PRs are independent of that pair.

The native-call path requires a rebuilt mixed guest library. Build the new `native-object` with `--features native`, pass that binary to `compiled-guest/tools/build.py --native-compiler`, and pass the retained v14 object directory to `--native-retain-entries`. Regenerate and relink into a new immutable library, then confirm the library/compiler lineage in the game run manifest. Updating the host executable alone leaves the old v14 execution objects active.

The integrating owner retains the combined movie/menu/forest run. Confirm the ASTC direct/copy counters and normal rendering, then attempt actual gameplay. This evidence establishes buildability, preserved native selection and emitted direct-call paths. It does not establish candidate execution, a measured FPS gain, full-speed movies or playable forest gameplay.
