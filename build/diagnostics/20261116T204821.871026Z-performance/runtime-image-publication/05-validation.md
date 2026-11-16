## Problem

A shared artifact key alone cannot prove that two real directory occupancies emit identical code. The captured prior request contains 14,824 entries, padded to 16,384 by the old startup policy; the later cold request contains 32,768.

## Change

Add a capture-local command using those two authenticated records and their existing source closure. Under the captured memory budget and a 60-second total ceiling, compile the prior input, require a cache hit for the later input, then independently compile that later input. Compare complete artifacts, inspect runtime-array declarations and validate both fresh SPIR-V outputs.

## Expected result

A reproducible receipt distinguishes input-key equivalence, typed cache reuse and independent emitted-artifact equality.

## Validation and dependency

Depends on the complete runtime-image stack and its built `prepare-shaders` binary. Python syntax and whitespace checks passed. **The command has not run; build, compiler equivalence and GPU behavior remain unvalidated.**

Publication is limited to this script, `result.json` and selected text logs. Staged source closures, binary requests, artifact caches and emitted `.spv` files are private working inputs/outputs and must not be committed.
