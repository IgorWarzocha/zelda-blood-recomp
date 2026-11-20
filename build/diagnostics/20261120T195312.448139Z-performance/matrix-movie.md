# Cooperative HMMA movie smoke

The native NVN renderer installed the three exact server-prepared products from the [offline trial](../20261120T172614Z-cta-native-offline/shader-scan-trial.md). The guest consumed both changed products and the unchanged single-bank control in the opening movie. The run ended cleanly after its 24-second first-present budget. No legacy NVN fallback or GPU fault was reported.

This was a focused acceptance run, not a timing comparison. A private profile used three real retained compute startup recipes, the ordinary checked artifact store and the device-keyed Vulkan cache. Unrelated graphics startup hints were left empty. The opening stalled while other live compute products compiled. The final eight HUD samples showed 59.0–62.6 guest presents per second and 59.0–62.5 guest-delivered movie pictures per second. Guest presents measure WSI acceptance, not scanout. Video reached 10.600 seconds of media time. One window snapshot showed the dark opening skyline. This run does not establish a speedup, complete-movie playback, visual parity or gameplay acceptance.

| Native source prefix | Offline SPIR-V fingerprint | Game evidence in `game.err` |
|---|---|---|
| `2cb147e3` | `e1d1d32d6ec372032d3a5887a6b1e172c604aea8510ad7ef4c065c18c16db974` | Installed 204, shader and PSO consumed 428–429 |
| `5fa02f97` | `394013b4998371fe84a14a422af66990126dda46eb8bd5592674eaf0100c9ff0` | Installed 214, shader and PSO consumed 405–406 |
| `d3004450` | `f2c8028b9f01ffa7b4e17f2df61c89af47ff44c92c219cce257078b7f82c1d72` | Installed 143, shader and PSO consumed 407–408 |

All three were checked cache hits, admitted to Vulkan before use. The two changed pipelines needed cold driver compilation, separate from shader preparation: the complete three-product compute startup took 36.940 seconds. The verified shader compiler was `0d3fcee6c9f18bed82a0e2ccf2d3066d9fa6118f8675bd23581111ba813847d3`. Radeon RX 9070 XT, wave32 F16 cooperative matrices, FSR Quality at 1920×1080 output on Gamescope.

Host source started at `7d979eee618e51e7ff3afe10bf8bbf5bd114bf03` with pre-existing tracked edits. The foliage owner committed two of those already-present files plus an evidence-only file as `0e422792` during the build. The tracked source diff against `7d979eee`, excluding that evidence directory, still matched the build-start checksum `0fd86799215245f00c386f14d28b09bde7c655b70acd7076ca892366db3599e7` when verified during the run.

- Host SHA-256: `030901378e149173d5ef1a461025746b658ac822cc3b71d69fad8f2565bd3415`
- Guest library SHA-256: `9bf3a9004c2e0a6d0c9b702ce441c98635e9d01a2ce6680e6cc99aa01f24c9a3`
- Log SHA-256: `5c1151b49f4c9f86d69056ee33751b5deeb2c614a869592a51ec38b4d7ee8b11`
