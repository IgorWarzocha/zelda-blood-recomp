# Native vertex position defaults

The captured fog vertex program exports only X/Y. Native emission omitted the existing position initializer, leaving Z/W undefined in the SPIR-V supplied to Vulkan. Source commit 00d04c0b6bda5d5128316bde45cf6c2cbc3e983a applies the existing `(0,0,0,1)` initialization to native vertex programs before guest exports. Every later guest store remains unchanged.

This is a reference-backed compatibility correction. Build43 passed and Run47 exercised the revised compiler. The exact newly prepared fog vertex artifact contains the initializer, but the forest remains visibly white and unusable. This change does not establish or fix that visual cause.

## Authenticated observation

The closed Run43 operation was captured on revision 39090080b86fa59951a4216eb47e2e6333974523 with compiler 039024c449d97d3c8ead4df967ed9c1c8e61c60ac6b36ffba2226e5fd729093c. The operation metadata reports completed physical input and output tickets with storage-fault validation. This confirms the captured product identity, not a particular hardware position value.

| Boundary | Observed identity or result |
| --- | --- |
| Vertex source | `edb66d265d8a1b2aef499aac3e542608ffea10b93b63be08f1da6d7de3ee2786` |
| Original record | `b57b9ecd75d7bcd8a4763089ae3916704d0b9f5cc3ccea1219e83662b65bf095` |
| Declared code | 512 bytes, including the 128-byte graphics header |
| Position header mask | OMAP SystemB byte 53 is `0x30`, selecting X/Y and omitting Z/W |
| Original position export | Native site `+0xb0`, AST `0x322`, address `0x70`, two components from R0/R1 |
| Captured SPIR-V | 6,776 bytes, SHA256 `d3a2d8976351e0bff9007f6c98f814c25d2b3d39a690a6ac3cfd068e152effb9` |
| Content fingerprint | `735f1a973eed0072c2a5a4640c8a29ae503864b8d5eb65cb4bf45553891a3845` |
| Actual output | Position variable has no initializer. Its only stores write members X/Y |
| Driver rewrite | No Binding decorations exist in this vertex module, so the applicable heap binding rewrite changes no words |

The inspector authenticates both source-store envelopes and their checksums, then follows the native origin to the exact original record. It scans the complete declared original code extent for attribute stores. It parses the actual SPIR-V instructions and checks the output position variable, accesses and stores. The content fingerprint uses the actual retained ProgramInfo stage, ABI 1 and native Vertex index 0.

The captured source has no Z/W export that could be lost by the decoder. The source header agrees with the original AST. The problem is the omitted initial value.

## Downstream code supplied to Vulkan

The JSON receipt pins each source excerpt to the Run43 revision.

1. NVN ProductWords returns the retained artifact's SPIR-V.
2. The normal native stage constructor uses those words. The separate glyph instrumentation selector does not select this fog pair.
3. The Vulkan heap canonicalizer only rewrites Binding decorations. This actual vertex module has none.
4. Pipeline creation passes the selected words to ShaderModule::new.
5. ShaderModule::new supplies those words through ShaderModuleCreateInfo. The enabled maintenance5 path retains borrowed SPIR-V.

There is no downstream position initialization. This establishes the input module supplied to the driver. It does not inspect proprietary driver machine code or measure physical export registers.

## Compatibility basis

| Reference | Pinned revision | Initializer |
| --- | --- | --- |
| Hookshot | `6fb89a33fe6f1f576eb9f8072eb031366cbcc4b5` | VertexB prologue stores `(0,0,0,1)` to output_position |
| Longshot | `ac7787515f7c4ca9dc48d70cad74dc009f0172d1` | Same VertexB SPIR-V initializer |
| Lichii | `56deaeec436525ebac13a29848246c3f61b895a8` | Same SPIR-V initializer, also explicit in GLSL |

Hookshot's native vertex route constructs a VertexB environment. The receipt includes this route and the exact initializer excerpts. The three implementations share translator ancestry. They are not three independent hardware measurements.

NVIDIA's [Shader Program Header document](https://download.nvidia.com/open-gpu-doc/Shader-Program-Header/1/Shader-Program-Header.html) supports the component mask interpretation. It does not define the value of an omitted position component. The default is therefore reference-backed compatibility, not a claimed SPH guarantee or direct console measurement.

## Scope and invalidation

The source change removes only the native exclusion from the existing entry initializer in `ampere-spirv/src/emit/state.rs`. The value remains `(0,0,0,1)`. Stage::Vertex and the declared-position check remain. Initialization runs once before guest control flow, and subsequent exports overwrite their selected components. Generic varyings and other shader-stage outputs receive no new initialization.

The source file is 307 lines. Rustfmt and `git diff --check` passed before publication. The integrating root subsequently built and ran this source in Build43/Run47. No tests or synthetic inputs were used.

`shader/native_identity.rs` recursively hashes `ampere-spirv/src` Rust files. The shader-side preparation exclusions do not include this emitter. Build43 produced a genuine new compiler identity and ordinary artifact invalidation. No cache key or identity policy was modified.

## Reproduce the bounded inspection

The inspector reads the already-closed capture and pinned local source revisions. It does not invoke a compiler, disassembler, validator or GPU. Its only subprocess is git for immutable source reads.

From this persistent worktree, use a fresh output path:

```sh
python3 build/diagnostics/native-vertex-position-20261117/inspect_position_contract.py \
  --output build/diagnostics/native-vertex-position-20261117/position-contract-new.json
```

Committed metadata:

- `position-contract.json`, SHA256 `1fbb5fe3d6e7a02ca3ebc28faa49134b33454b5614d235a645b5b994ad990e8b`.
- `inspect_position_contract.py`, SHA256 `7cb58ae9f88526b36640fd6843b10d631ec674d05360b5b3bd3c0070263b85a9`.

Raw guest code, SPIR-V, images and capture payloads remain private. The actual integrating run is summarized below.

## Actual Build43 and Run47

Build43 at revision `5a862919e5646ac875fc8205f7b16714e09d06e2` passed in 168.699 seconds. The host SHA256 is `e221ec172c1024faff9a14c145703fa4ba9c8006379e9543a073a5179d2865c1` and the new compiler identity is `9c3def923048b7f00f188527ad38ebb2c62bd7494ee4f5626239fdbe7ba4dfd2`. The complete build and closed-run identities are in `run47-validation.json`.

The [independent prepared-product proof](https://github.com/IgorWarzocha/zelda-rust-recomp/blob/c25d3b808bdf42d029da68c3b0e2d13de65be87d/build/diagnostics/run43-fog-d3-20261117/run47-position-product.json) authenticates the exact retained request, source, new compiler key and full artifact fingerprint. The new 1,730-word vertex module first stores X=0, Y=0, Z=0 and W=1, then preserves the two guest X/Y stores. Its whole interface and ProgramInfo match the old product. This proves prepared output, not an independent runtime-selected-module or GPU-execution join.

Root viewed Run47 window-956.png (SHA256 `3597de1cf9eef4586bdf7b06d51c3ca172fe0acc1c21a3902d8fd5efbe6efa2a`): white player and world, faint terrain and forest HUD. Visual acceptance failed. Root then sent SIGTERM, observed the process gone within about 8.007 seconds, and the runner reported exit0. No forest, FPS or audio/video success is claimed.

For context, root's bounded normal-menu report contains 106 interior Options meter samples with median 42.0 (36.8–43.9), and 95 Title samples with median 74.6 (71.4–75.6). These rolling meter distributions are not a before/after performance result for this correction. Frame capture, phase profiling and metadata audit were off; the causal marker and trace were absent.
