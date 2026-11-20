# Prospective offline shader-scan trial

**Useful.** The frozen ranking led to a removable scratch reuse barrier in the largest compute product. The guest's explicit workgroup barriers were correctly lowered. The combined control-barrier rank hid that distinction and the old guest BAR count missed `0xb1d` entirely.

Selection was from the existing `shader-scan-compiled-v1-private.json` before decoding any candidate. The report joined 3,359 distinct compute products without errors. Its SHA-256 is `118c1d9ce3455b8adcc36f5da6299480a430ae2d42a44503dfdd3c89d273eae1`. The producer stream SHA-256 is `542d302a305dc3ae7c8fa27969faf6f666180b0bd426f2e45cd29440c57823b5`. Selected the first-ranked original for SPIR-V words and control barriers, `c070329c…`. Used the next two control-barrier families as K16 matrix controls.

| Original prefix | Guest K16 HMMA | Guest BAR | Emitted workgroup barriers | Emitted subgroup barriers, before → after | SPIR-V words, before → after | Combined workgroup storage, bytes |
|---|---:|---:|---:|---:|---:|---:|
| `c070329c` | 768 | 48 | 48 | 1430 → 957 | 433022 → 447043 | 8192 → 13312 |
| `0b184079` | 464 | 58 | 58 | 529 → 529 | 227440 → 227440 | 15360 → 15360 |
| `a54d9eb2` | 576 | 0 | 0 | 447 → 310 | 235139 → 235083 | 8416 → 12512 |

The selected product repeatedly used one subgroup's LDS tile bank for successive cooperative batches. For example, four consecutive batches passed the preceding K16 result to the next batch as a fragment, yet each batch still fenced before overwriting A and B and fenced again to publish the next inputs. K16 still needs two distinct K8 MMAs for guest F16 rounding. Neither the guest BAR nor guest LDS visibility imposes the additional scratch overwrite edge. The banked route alternates disjoint scratch and uses each batch's existing publication barrier to retire reads of the other bank before that bank next recurs. Export barriers, shared-memory ordering, guest BAR, control flow, and cooperative load, multiply-add and store counts stayed intact. `0b184079` did not fit the two-bank budget and retained the exact SPIR-V fingerprint.

The largest product loses 473 subgroup barrier sites and adds 1,591 integer additions and 1,580 access chains in its optimised SPIR-V. This is less synchronisation, with a larger address stream and footprint. The smaller eligible control loses 137 subgroup barrier sites with a slight size reduction. No GPU timings, device correctness or FPS inference.

## Reproduction

- Frozen baseline source `da5889ec2f44e524d6fb624641270ac56f13184b`, compiler `f98eee7c52ca4513d0c0280cf9159ac043f5116e9d9aa60cb26811e4a40d59c2`, producer SHA-256 `e0d0e3269fc4ce7cf3dac43373bd1f6afc3e1819c127a7c1fbd7548f77dcf8fb`. Re-emission matched all three original receipt fingerprints and complete cache-record checksums.
- Candidate is the same source with the banked scratch patch in `9b3fed19`. It is on `shader-scan-matrix` to leave concurrent desktop diagnostic builds on the baseline compiler. Compiler `0d3fcee6c9f18bed82a0e2ccf2d3066d9fa6118f8675bd23581111ba813847d3`, producer SHA-256 `bc44d7962fd4cbf49256654dd2ffb7766911bb5d352d1b2d71066b45336bb894`. Rust 1.99.1, SPIRV-Tools 2026.4.
- Ran on igor-server with independent empty stores, the same source records and the same native route and target fields from `request.tsv`: `ZELDA_NATIVE_SPIRV_OPTIMIZE=1 prepare-shaders --native-preparation-job ROOT original ORIGINAL 32 1 1 1 1 - native`. The production optimizer validated input and output. All three resulting modules also passed `spirv-val --target-env vulkan1.4`; all typed interface and program payloads matched baseline.
- Selected artifact fingerprint: `cd2100b7520d191e8727171b092a13b59e05e58f8e931a437571e1758e16421c` → `e1d1d32d6ec372032d3a5887a6b1e172c604aea8510ad7ef4c065c18c16db974`. The isolated replay tree was removed after native movie acceptance. The ordinary game cache and run receipt were retained.
- Replayed the scanner's new scope ranks on the three original receipts with zero join errors. The explicit BAR counts are now visible beside the subgroup results. Workgroup barriers no longer contribute to subgroup rank.
