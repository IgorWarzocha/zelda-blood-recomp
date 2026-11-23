# Ordinary GPU accounting on the required toolchain

Closed-run evidence, 2026-11-23. All three runs use Rust 1.100.0/LLVM 23.1.5 and the same guest image. The FPS rule is the exact monotonic input release +77..107 seconds, joined through each run's own startup clock bridge. There are no native compilation rows inside these windows. Raw values, hashes, source IDs, flags and endpoint bounds are in `ordinary-rust100-gpu-comparison.json`.

| Run / runtime | Exact FPS | Approx. gfx accounting | Median resident VRAM | Median resident GTT | Median process RSS |
|---|---:|---:|---:|---:|---:|
| 062812 / baseline 3ef672b0 | 2.251853924 | 44.9410% | 13.366065 GB | 0.767713 GB | 13.246106 GB |
| 055557 / candidate 09121f92 | 2.033197573 | 50.4413% | 14.168838 GB | 0.812876 GB | 14.136007 GB |
| 070141 / candidate 33e4d32e | 2.038216295 | 50.5217% | 14.140264 GB | 0.792855 GB | 13.858353 GB |

All runs ended without an escalated stop. Root separately observed the expected Forest scene and confirmed normal automatic power policy. Baseline 062812 and current 070141 have zero compilation rows in the entire run; candidate 055557 has four earlier rows and zero in the FPS/CPU windows.

The latest candidate changes FPS by +0.247% from 055557 and remains -9.487% below the required-toolchain baseline. Its gfx counter ratio is also essentially unchanged. This evidence does not establish an FPS gain from the explicit preprocessing change.

## What the counters establish

Each row has four exact-game fdinfo snapshots, spaced about 8.05 seconds apart. The enclosed spans are about 24.17 seconds inside the larger selected FPS windows. The gfx numerator is the change in `drm-engine-gfx`; the denominator is the separation between nearby screenshot-finish timestamps. fdinfo itself was read afterward and has no separate retained timestamp. Its accounting includes engine waiting and must not be called active shader time, useful GPU utilization or GPU frame duration. The encoder counter does not advance inside these spans.

| Run | Gfx counter delta | Nearby anchor span | Approx. displays bracketed | Gfx accounting per display, approximate |
|---|---:|---:|---:|---:|
| 062812 | 10.859581 s | 24.164103 s | 51–57 | 0.190519–0.212933 s |
| 055557 | 12.191410 s | 24.169493 s | 46–51 | 0.239047–0.265031 s |
| 070141 | 12.210787 s | 24.169415 s | 47–51 | 0.239427–0.259804 s |

The display brackets use sparse logged presents around the screenshot timestamps. They improve scope over dividing unrelated whole-run totals, but remain approximate because the actual fdinfo read time was not recorded. Subtracting this accounting from wall time would not measure CPU cost.

## Memory and missing measurements

Resident bytes sum the exact process's distinct DRM clients. They are not a physical-memory deduplication across shared clients, nor a measurement of one cache or allocator. Existing buffer allocations suballocate shared device-memory blocks; these data do not support a dedicated allocation per publication. Swap is zero in all selected snapshots.

No sysfs sampler ran. Device-wide busy, clocks, watts, memory-controller load, bandwidth and shader occupancy are unavailable. RGP captures used different diagnostic conditions and are kept separate. Cold windows and historical Rust 1.99 controls are excluded from the acceptance comparison.

Primary definitions: [DRM fdinfo usage statistics](https://docs.kernel.org/gpu/drm-usage-stats.html) and [AMDGPU sysfs sensor documentation](https://docs.kernel.org/gpu/amdgpu/thermal.html).
