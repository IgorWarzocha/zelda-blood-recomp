# Recovering a two-exit loop from a frozen Zelda shader

The exact `eularian_fluid_simulation_draw` fragment moved from block dispatch to structured control flow. The archived inputs did not yield a loop with multiple latches. This fragment instead exposed a single latch and two exit paths with separate scalar tails. Longshot's `structured_control_flow.cpp` at `a104182` informed the separation of the loop header, continue construct and merge. Here the exit predecessor supplies the tail selector directly as SSA.

| Exact native product | Flow before → after | Unoptimised words | Optimised words | Optimised phi instructions |
|---|---|---:|---:|---:|
| Fluid simulation fragment `75b0cd7a` | BlockDispatch → Structured | 164,369 → 163,742 | 111,644 → 103,820 | 1,416 → 1,259 |
| Nested-loop compute control `3b02e1ec` | BlockDispatch → BlockDispatch | Not collected | 51,859 → 51,859 | 485 → 485 |

The fragment's guest-PC switch is gone. The two switches in the optimised candidate branch on literal zero and are SPIRV-Tools structural artefacts. Its 252 memory barriers, zero execution barriers and typed payload are unchanged. The control's SPIR-V is byte-identical. These are offline emission results, not GPU timings or gameplay acceptance.

## Branch verification

Guest slots are relative to the first instruction. The raw SPIR-V for both typed jobs shows the following edges and selected operations:

| Guest branch | Taken | Not taken |
|---|---|---|
| 142, `!P0` | Baseline writes PC 163. Candidate branches to the loop merge with selector true and executes slots 163–168. | Both execute slots 143–154 and reach the latch. |
| 155, `!P0` after the new comparison | Baseline writes PC 99. Candidate branches from the continue block back to the loop header at 99. | Baseline writes PC 156. Candidate reaches the loop merge with selector false and executes slots 156–161. |

Both tails still join at 169. Their six register writes match, including the different source register for the last write. The texture at slot 103 remains explicit-LOD inside the loop, with the same descriptor fault path at byte 1648. The proof excludes participation-sensitive instructions from the reconstructed region and rejects outside entries into either tail. Cross-loop escapes retain dispatch.

## Reproduction

- Frozen baseline source `dc70269a2094c62f20c59d0dc0f7fb71c808cfcd`, compiler `f98eee7c52ca4513d0c0280cf9159ac043f5116e9d9aa60cb26811e4a40d59c2`, executable SHA-256 `00bd95b93368644791a64b570f9774c07bd7e1ccc99c806ae67b6f646aafa762`. Fragment fingerprint and complete cache-record checksum matched the original preparation receipt. The control matched its receipt as well.
- Candidate source `998c5a809d5b4486858cf5b3733e1a40669ca47b`, compiler `ef43e1ecef572a729d6b45c149b7c2e5732d139f3c53d08a26866f1c23c0a9d5`, executable SHA-256 `43857a6a1491e320365ed7e0a01e5777db6b03aea5f800eaf3d67a056d212d6e`. Rust 1.99.1, SPIRV-Tools 2026.4.
- The native worker compiled the retained graphics request `cf0f4ec18f8017a7f61cf350314f1c19dcbfe0adfcdc1544bfbcfb18e3cc5572`: `prepare-shaders --native-preparation-job ROOT graphics REQUEST:32:8388606 32 1 1 1 1 - native`. The compute control used `original ORIGINAL` with the same target facts. Separate empty stores used `ZELDA_NATIVE_SPIRV_OPTIMIZE=1` for the production path and `0` to inspect original control. All four fragment modules and both optimised compute modules passed `spirv-val --target-env vulkan1.4`.
- Optimised fragment fingerprint: `120265db9ea18c6f7830e0b536a272f7649daf5ace2026c54942a32048d1e3ef` → `a623a402c3a0a44183c8de5cf7f97822da842e56f394f2043c17fb36b548fa89`. The replay logs remain private on the server beside this capture. After integration, the duplicate source records, binaries and disassembly were removed. The shared capture cache was not pruned.
