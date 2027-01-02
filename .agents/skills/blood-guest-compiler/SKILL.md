---
name: blood-guest-compiler
description: "Read before editing the Blood ARM64 guest compiler (guest_lift/, llvm_sys/, guest_image/, guest_bridge/) or rebuilding oot-rust-native.so."
---

Keep decoding, analyses, and backend IR cleanly separated from LLVM codegen while preserving guest ABI compatibility with `guest_bridge/` and `cpu_runtime/`.

## Architecture boundaries
- **Backend-neutral IR:** never leak LLVM handles into decoding or analysis passes under `guest_lift/`. Keep LLVM C API calls isolated in `llvm_sys/` (wrapping system `/usr/include/llvm-c`, `-lLLVM-23`).
- **`guest_bridge/` staticlib:** build with `--emit staticlib --rt-prefix zelda_guest_rt` and `BLOOD_CPU=znver3 --release --opt 3`. Keep `c_flags` compatible with Blood's sanitizer (do not pass disallowed flags such as `-mtls-dialect=gnu2`).
- **ABI & execution contracts:** read `compiled-guest/AGENTS.md` before changing continuation frames, fibre switches, FP environment transitions, checkpoints, or patch pages.

## LLVM-23 lowering traps
- **NaN-preserving float comparisons (`llvm_integer.blood`, `llvm_fp.blood`):** emit `FCMP_UNE`, never `FCMP_ONE`, where unordered/NaN must branch consistently with ARM64 semantics.
- **CPU target selection:** `--cpu native` uses the host CPU LLVM reports and falls back to `x86-64-v3`. Keep `--cpu x86-64-v3` working for portable builds.

## Tiered parallel emission & hot layout
- Avoid LLVM's single-core tail on oversized cold functions: isolate functions `>= 4 KiB` (`HUGE_FN_BYTES=4096`) and profiled hot functions outside the hot cluster into dedicated shards, schedule shards largest-first by quadratic instruction weight (`insns^2`), and lower cold functions `>= 16 KiB` (`TIER_FAST_BYTES=16384`) with `function(mem2reg)` at `CodeGenLevelNone`.
- Hot-cluster `-O2` BFS bundling runs hot functions and closed leaf callees in one `-O2` module for cross-function inlining while preserving per-function `.text.cg_core_<hex>` sections so `--symbol-ordering-file` and `ZELDAHOT01` `.so.hot-rx` companions remain valid.
- When passing `--layout-profile`, capture fresh profiles with `zelda bench --static --no-build --profile-cpu` so `maps-at-trigger-private.json` and `synchronization.json` match the sampled DSO.

## Patches, parity & qualification
- `zelda build guest` auto-selects `private-game/oot-fsr-projection-v13.patches` (DynamicFPS patches) when present, falling back to public `compiled-guest/patches/oot-native1080.patches`. Never commit private patch files.
- After decoder or analysis edits, confirm zero rejections with `guest-lift audit` and run `~/.blood/bin/blood check --all-errors && ~/.blood/bin/blood test guest_lift`.
- `zelda build guest` overwrites `build/compiled-guest/result-blood-znver3/` unless given `--out`. Keep the previous working guest `.so` as a rollback before repointing `build/compiled-guest/oot-rust-native.so`, and qualify candidates with `zelda ab` (plus `window-*.webp` inspection).
