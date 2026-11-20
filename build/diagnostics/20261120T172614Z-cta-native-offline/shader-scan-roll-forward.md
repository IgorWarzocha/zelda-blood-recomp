# Shader scan: global admission and sampled textures

Continued from the frozen compute and fragment shortlists after the HMMA trial. The next distinct signals were small-shader expansion from cloned address searches, density from scalar access control flow, and fragment expansion from repeatedly selecting the same sampler policy.

## What changed

- **Share cold address searches (`935b4f81`).** The top compute expansion candidate has seven 128-bit stores. Each had an inline directory search for the whole-store probe and another four for the scalar fault fallback. A plain helper now serves 5–47 potential probes, without the invocation-local cache used by denser shaders. Shorter shaders stay inline. The vector fast path, permission and width checks, component order and partial results are unchanged.
- **Retain a singleton sampler's policy (`b296c558`).** The texture emitter retained the singleton's element at entry, then reread its policy through the same checked table for every TEX. Carry both facts through the same executed key match. No sampler or texture bytes are cached. Missing handles still fault, and software wrap, larger and runtime-header sampler groups, and typed image alternatives retain their own semantics.
- **Use one scalar global fault arm (`ad3699fe`).** Missing and misaligned translations each emitted a fault with the same guest address, access, width, PC and pre-access registers. One validity check now selects the access or the same fault. The vector decision and per-word fallback order are unchanged. This also cuts dense-shader code without touching strong-access fences.

| Frozen original | Optimised words, before → after | Structure or control |
|---|---:|---|
| Compute `dec27c32` | 17033 → 8107 → 6847 | Directory CFG reduced emitted loops from 36 to 2 |
| Compute `4d6809fe` | 3951 → 2941 → 2761 | One vector store, loops 5 → 1 |
| Compute `480dd2c3` | 3947 → 2937 → 2757 | Related one-vector control |
| Compute `41523724` | 4978 → 3440 → 3170 | Mixed scalar/vector, loops 7 → 1 |
| Compute `70aad64c` | 31389 → 31389 → 25494 | Dense search stayed bit-identical with outlining alone. Fault consolidation removed 262 conditional branches and preserved all 222 fences |
| Fragment `dab438c8` | 17053 → 16006 | 10 guest TEX sites, 10 derivative pairs and 40 typed sample bodies retained |
| Fragment `5fccdc22` | 9330 → 8943 | 4 derivative pairs and 16 typed sample bodies retained |
| Fragment `50906102` | 11888 → 11391 | 5 derivative pairs and 20 typed sample bodies retained |
| Fragment `75b0cd7a` | 111644 → 98504 | Dense read control, 1453 → 869 conditional branches, all 252 fences retained |

Compute rows show baseline, outlining alone, then the complete stack. The two other dense-fragment controls dropped from 87505/87688 to 74680/74863 words with their 158 memory barriers intact.

## Closed leads and remaining boundary

- The remaining top compute expansion rows (`ae94879e…`) have 34 cloned loops for 34 statically possible LDG/STG probes. They are the same search family. The control-barrier list is matrix-heavy even below the top three. The largest remaining products in both stages and the instruction-dispatch lane belong to the separate control-flow work.
- The fragment TEX multiplier is four legal descriptor types: floating colour, signed integer, unsigned integer and physical depth. These are alternatives behind handle and policy checks, not evidence of four dynamically executed samples. The repeated sampler lookup was independent of that selection.
- The ranked memory fences are accounted for. `70aad64c` has 111 order-5 LDG/STG sites, no explicit fences and 222 generated fences. `75b0cd7a` has 125 order-5 loads, two encoded waits and 252 generated fences. Both modules use GLSL450. Vulkan memory-model enablement and specialisation currently travel with the compute HMMA capability. Removing the non-HMMA compute fences requires independent end-to-end qualification of the Vulkan memory model. Fragment CTA also needs a stage-legal semantic mapping. The raw count is no licence to drop those fences or the explicit waits.

## Validation

The isolated server tree used `7d979eee618e51e7ff3afe10bf8bbf5bd114bf03` plus the three commits above on `shader-scan-next`. The normal offline worker used the captured native route and target, including wave32, retained float and matrix facts, and optimizer enabled. For fragments, it replayed the exact retained graphics recipes at width 32 and sampled limit 8388606. Baseline compiler `f98eee7c52ca4513d0c0280cf9159ac043f5116e9d9aa60cb26811e4a40d59c2` used its verified frozen producer. The complete stack compiler was `b77e2a3ad785404f6e683bf832bd871670f0f42434b59305fe86b7fb4e6fdefa`, producer SHA-256 `fd4bbc11e0926bad86d5bcee03a52f6897fe3455d74823539be85e1ee2b2d137`.

The production optimizer validated input and output. Replayed compute and fragment artifacts passed standalone Vulkan 1.4 validation. All five compute and three sampler-control typed payloads matched baseline. The complete stack reproduced the same three sampler-control fingerprints as the intermediate sampler build. Private exact products and jobs are under server `build/scan-span.VQ6zJS`. The scanner's new probe/memory-model labels were checked against five checksum-matched original compute products and seven receipts, with zero join errors.

For desktop acceptance, use a Load route rather than movie-only. The existing `20261120T200113.097164Z-performance` baseline consumes the exact `dec27c32` and `480dd2c3` products after the movie stops, at lines 2513 and 2525 respectively. The final stack fingerprints expected for those products are `fb664b3b1cced1e06f4a8a5b3d6e0c081f1d28648941cd931c6bd78ccff54c6f` and `dafb1bd074c5b111f3066959707a03d8867c5f42900f4e954159845e93197524`, unless another emitter change affects those exact sources. There is no candidate game or timing result yet.
