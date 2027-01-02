---
name: shape-recompiled-code
description: "Use for inflated generated IR, native fallback, repeated dispatch or state exchange, and redundant compiler products."
---

Cut guest/bridge execution overhead and compiled shader waste based on real `cpu-profile-private/report.txt` and `perf.data` measurements.

## Guest bridge & emission fast paths
- **ARM64 `FPCR.FZ=1` → x86 HW AVX/FMA lowering (`guest_lift/src/llvm_fp.blood`):** the bridge already installs `MXCSR` `FTZ+DAZ` (`0x8040`) whenever `FPCR.FZ=1`, matching ARM64 subnormal input flushing. For `FOP_MUL`/`FOP_MULX`/`FOP_NMUL`/`FOP_MADD`/`FOP_DIV`/`FOP_RSQRTS`, the only discrepancy between ARM pre-rounding FZ and x86 post-rounding FTZ is an exact subnormal rounding up to the smallest normal (`0x0080_0000` f32 / `1<<52` f64). `fp_reject_cond` sends `|v| == min_normal`, NaNs, `FOP_RSQRTS` infinities and directed rounding to the exact fallback (`fp_exact_call`) instead of using multi-instruction pre-guards.
- **Minimize per-call/per-leaf bridge overhead (`guest_bridge/`):**
  - Throttle `clock_gettime(CLOCK_MONOTONIC)` inside high-frequency leaf/checkpoint probes using frame request counters rather than calling vDSO on every single basic block/leaf.
  - Use MXCSR-only `stmxcsr` / `ldmxcsr` (skipping `ldmxcsr` when unchanged) instead of legacy x87 `fegetenv` / `fesetenv`, while preserving `Frame` ABI layout. Pass captured `mxcsr` into `br_fp_restore_from` and fuse `br_fp_restore_and_sync` on callbacks (`guest_bridge/csrc/bridge_sys.c`) to cut `stmxcsr`/`ldmxcsr` stalls.

## Shader translation rules
- Keep shader changes coarse and semantic (fix the lowering class, not per-shader hacks).
- Never emit eager `SubgroupLocalInvocationId` or unnecessary `VulkanMemoryModel` on read-only fragment shaders: on RDNA 4 / RADV, unnecessary subgroup-size pinning disables wave64 on tiny fragment shaders and unnecessary VMM forces L0-bypassing memory scopes.
- Keep intra-CTA `STRONG.CTA` (`order == 5`) fences scoped to workgroup stages (`Compute`/`Task`/`Mesh`) rather than full device barriers on fragment shaders, and check `OpVariable Function` scratch arrays in host compute shaders (`bc7_encode.comp`, `astc_decode.comp`) to avoid VGPR/scratch spills.
- **Never rely on SPIR-V `DontInline` function control on RADV:** Mesa RADV unconditionally runs `nir_inline_functions` (`mesa/src/amd/vulkan/radv_shader.c`). Keep per-access helpers (`native_page_table_lookup`) branchless and tiny in straight-line SSA over the **1-level sparse flat page table** (single PTE load, zero L1→L2 stall). Deduplicate cold exit blocks (`native_return_inline`, covering `native_fault_flush` and fragment exports) by wrapping `main` in one outer `OpLoopMerge(epilogue, cont)` and emitting `OpBranch epilogue` for exits at `loop_depth == 0`.
- **Qualify constant banks per-bank (`qualified_constant_banks: u32`), never all-or-nothing `bool`:** one optional/unbound user UBO bank must not strip `s_load` / `s_load_b128` widening from `C0/C1/C2/C17` and other bound banks.
- **Keep `ampere_spirv` `Function` `OpVariable`s unconditional:** never conditionally skip declaring `g.pc` or the shared scratch in `NativeState.function_variables` (`lo`, `cb_result`, `cas_seen*`). `forward_flow` can still emit inner fallback dispatch loops using `g.pc`, and several emitters share the scratch vars. Unconditional `Function` variables have zero GPU cost (NIR `mem2reg` strips unused ones) and prevent `Id is 0` RADV SIGSEGVs.
- **Gate `ROOT_FAULT_WORD` writes behind `fault_reporting` (default `false`) and specialize Fragment `alpha_test`:** keeping bounds-safe zero-slab clamping without `OpAtomicIAdd`/`OpStore` lets RADV see `writes_memory = false` (Early-Z, Hi-Z, NGG culling). NVN default `COLOR` sets the alpha test function to `8` (always), so treat **both `0` and `8`** as disabled (`alpha != 0 && alpha != 8` in `render/src/draws.blood`) to drop `OpKill` and unlock `EarlyFragmentTests` on opaque Fragment shaders.
- **Direct `VK_EXT_descriptor_heap` ABI invariants (`tic_meta` / `tsc_policy`):**
  - Every multi-candidate image dispatch (`TLD`, `TXQ`, `SULD`, `SUST`, and multi-sampler `TEX` fallbacks) must use a short-circuiting `else-if` chain (non-depth before depth on non-comparison ops), never a sequential `for` loop. Shared `tic_meta` matches both `depth=0` and `depth=1` float bindings, so a sequential loop re-executes `TLD` after the first fetch overwrites a reused coordinate register.
  - Compare runtime direct-heap image and sampler lookups against `u32.MAX` (the `absent` sentinel), never a per-binding count, because `base + slice * count + tic` is a global heap slot index.
  - Any host path that substitutes sampled textures (such as the FSR `Composite` in `render/src/scene.blood`) must go through the direct heap. `Descriptors.lend` fills a hidden slot of the bound table with its `tic_meta`, and the draw reads that slot's handle. Runtime sampled bindings (`VK_DESCRIPTOR_MAPPING_SOURCE_HEAP_WITH_CONSTANT_OFFSET_EXT`) bypass fixed-binding overrides.
- **Inspect compiled shader bloat offline before editing `ampere_spirv/`:** use `--gpu-shaders` (`gpu_shader_top` word counts, `wave32`, `cf`, `early_z`) before modifying translation passes.
- Preserve exact floating-point rounding, denormals, NaNs, saturation, barrier scopes, and fault ordering.
- Verify the loaded `.so` path in `run.json` and the `build/blood/zelda` that ran so stale artifacts never masquerade as active changes.
