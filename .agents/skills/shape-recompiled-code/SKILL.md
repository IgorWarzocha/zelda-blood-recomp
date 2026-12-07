---
name: shape-recompiled-code
description: "Use for inflated generated IR, native fallback, repeated dispatch or state exchange, and redundant compiler products."
---

Cut guest/bridge execution overhead and compiled shader waste based on real `samples.txt` and `perf.data` measurements.

## Guest bridge & emission fast paths
- **ARM64 `FPCR.FZ=1` → x86 HW AVX/FMA lowering (`lifter/src/native/fp_emit.rs`):** the bridge already installs `MXCSR` `FTZ+DAZ` (`0x8040`) whenever `FPCR.FZ=1`, matching ARM64 subnormal input flushing identically. For `Mul`/`Mulx`/`Nmul`/`Madd`/`Div`/`Rsqrts`, the *only* discrepancy between ARM pre-rounding FZ and x86 post-rounding FTZ is an exact subnormal rounding up to `min_normal` (`0x0080_0000` f32 / `1<<52` f64). Use a 3-instruction `|v| == min_normal` post-check to `slow` instead of multi-dozen-instruction pre-guards, admitting all ops under `FPCR.FZ=1` bit-exactly.
- **Minimize per-call/per-leaf bridge overhead (`compiled-guest/bridge`):**
  - Throttle `clock_gettime(CLOCK_MONOTONIC)` inside high-frequency leaf/checkpoint probes using frame request counters rather than calling vDSO on every single basic block/leaf.
  - Use MXCSR-only `stmxcsr` / `ldmxcsr` (~3 cycles, skipping `ldmxcsr` when unchanged) instead of legacy x87 `fegetenv` / `fesetenv` (~60 cycles), while preserving `Frame` ABI layout (`#[repr(C)]` `Env` size/alignment). Pass captured `mxcsr` into `host_from(cur)` and fuse `restore_and_sync(cpu)` on callbacks to halve `stmxcsr`/`ldmxcsr` stalls.

## Shader translation rules
- Keep shader changes coarse and semantic (fix the lowering class, not per-shader hacks).
- **Never rely on SPIR-V `FunctionControl::DontInline` on RADV:** Mesa RADV unconditionally runs `nir_inline_functions` (`mesa/src/amd/vulkan/radv_shader.c`). Keep per-access helpers (`native_page_table_lookup`) branchless and tiny in straight-line SSA over the **1-level sparse flat page table** (single PTE load, zero L1→L2 stall). Deduplicate cold exit blocks (`native_fault_flush` / fragment exports) by wrapping `main` in one outer `OpLoopMerge(epilogue, cont)` and emitting `OpBranch epilogue` for exits at `loop_depth == 0`.
- **Qualify constant banks per-bank (`qualified_constant_banks: u32`), never all-or-nothing `bool`:** one optional/unbound user UBO bank must not strip `s_load` / `s_load_b128` widening from `C0/C1/C2/C17` and other bound banks. When bumping observed compute recipe schemas (`NVNCOMP*`), upgrade legacy files whose identical payload hashes to the same filename instead of failing as a collision.
- **Keep `ampere-spirv` `Function` `OpVariable`s unconditional:** never conditionally skip declaring `self.pc`, `lo`, `hi`, `cb_result`, `image_policy_result`, or `cas_seen*` — `forward_flow` can still emit inner fallback dispatch loops using `self.pc`, and `LDGSTS`/`LDSM`/`images/cache` share scratch vars. Unconditional `Function` variables have zero GPU cost (NIR `mem2reg` strips unused ones) and prevent `Id is 0` RADV SIGSEGVs.
- **Gate `ROOT_FAULT_WORD` writes behind `Specialization::fault_reporting` (default `false`) and specialize Fragment `alpha_test`:** keeping bounds-safe zero-slab clamping without `OpAtomicIAdd`/`OpStore` lets RADV see `writes_memory = false` (Early-Z, Hi-Z, NGG culling). NVN default `COLOR` sets `AlphaTest = 8` (`NVN_ALPHA_FUNC_ALWAYS`), so treat **both `0` and `8`** as disabled (`!matches!(alpha_flags, 0 | 8)`) to drop `OpKill` and unlock `ExecutionMode::EarlyFragmentTests` on opaque Fragment shaders.
- **Direct `VK_EXT_descriptor_heap` ABI invariants (`tic_meta` / `tsc_policy`):**
  - Every multi-candidate image dispatch (`TLD`, `TXQ`, `SULD`, `SUST`, and multi-sampler `TEX` fallbacks) must use a short-circuiting `else-if` chain (non-depth before depth on non-comparison ops), never a sequential `for` loop. Shared `tic_meta` matches both `depth=0` and `depth=1` float bindings, so a sequential loop re-executes `TLD` after the first fetch overwrites a reused coordinate register.
  - Compare runtime direct-heap image and sampler lookups against `u32::MAX` (the `absent` sentinel), never `RUNTIME_SAMPLED_COUNT`, because `pool_base + slice * count + tic` is a global heap slot index.
  - Any host path that substitutes sampled textures (such as `native_scene` FSR `Composite` and postprocess compute) must also fork `RootState` (`image_pool_base`, `image_pool_count`, `tic_meta`) into a per-frame-slot direct override bank — `VK_DESCRIPTOR_MAPPING_SOURCE_HEAP_WITH_CONSTANT_OFFSET_EXT` bypasses `DescriptorMaterial` overrides for runtime sampled bindings.
  - When bumping shader ABI versions, classify older retained graphics/compute request ABI mismatches as `incompatible`/`skipped` rather than prewarm errors so `retained_complete` stays accurate.
- **Inspect compiled shader bloat offline before editing `ampere-spirv`:** check `TKNSPV03` artifacts in `native-products.sqlite` (48-byte header + zstd payload + 32-byte sha256) for call/branch counts and `vulkan-pipelines/*.artifacts.sqlite3` for compiled RADV binary sizes.
- Preserve exact floating-point rounding, denormals, NaNs, saturation, barrier scopes, and fault ordering.
- Verify the loaded `.so` / shader cache identity in run logs so stale artifacts never masquerade as active changes.
