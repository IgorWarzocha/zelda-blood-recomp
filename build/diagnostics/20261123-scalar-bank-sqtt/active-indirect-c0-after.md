# Private indirect C0: executed scalar-load gate passed

## Finding

The unchanged native compute shader now executes scalar memory loads for its private C0 contents. In the selected AFTER event, the 84 static C0 load-arm pairs match the BEFORE instructions exactly. Of those, 58 sites execute in the sampled waves and issue 6,358 readonly `s_load_b32` operations; their mutable alternatives issue zero loads. All 57 sites reached in the BEFORE sample are also reached in the AFTER sample and switch from the mutable arm to the readonly arm.

This validates the runtime qualification added for the private ComputeIndirect C0 target. The normal FPS run remains the performance gate; this capture does not establish an elapsed-time or FPS improvement.

## Unchanged native identity

| Identity | BEFORE and AFTER |
|---|---|
| Source | e56708812c5f7f49139149397d651cec85e3764b64e7a0d77fbb89e407eeabef |
| Native artifact | 3ca6f617b851c81a6c04a5735e8c51fa52e97c3176a4ca87a76354c16fb1445e |
| Retained key | 12d6eb8b29088e30b19a0e9b9746f2fc18c634fbb3dfe56c70f708b087b4f76f |
| API PSO | 4f9709948d5ad88d |
| Native CS symbol | _amdgpu_cs_main |
| Symbol bytes | 83,148 |
| Symbol SHA-256 | d625c0ab6e2210925c898c8481da3aca5a40e5ce5464ba972f1d0d96855c92a3 |

Each event is joined through its own capture process's driver pipeline map, code-object inventory and game source/artifact record. The AFTER map belongs to PID 1960312; the BEFORE map belongs to PID 1906527. No map is borrowed across processes. Both contain 42,191 SPIR-V words with the same recorded SPIR-V hash. Actual RGP events and sampled instructions establish execution.

Resources also match: 144 VGPRs, 108 SGPRs (128 allocated), no LDS or scratch, wave32 and theoretical occupancy of 10 of 16 waves per SIMD. The change selects an existing shader arm; it does not change the compiled shader.

## Observed path comparison

| Measurement | BEFORE | AFTER |
|---|---:|---:|
| Capture frame | 4378 | 4497 |
| Event | 3480 | 3823 |
| API call | DispatchIndirect(2817,1,1) | DispatchIndirect(2858,1,1) |
| Sampled / total waves | 69 / 8,451 | 71 / 8,574 |
| Static C0 arm pairs compared | 84 | 84 |
| C0 sites with sampled execution | 57 | 58 |
| Mutable C0 data-load hits | 5,927 | 0 |
| Readonly C0 data-load hits | 0 | 6,358 |
| Shader duration, microseconds | 1,284.394 | 1,297.465 |
| All wait-load displayed issue cost | 5.73% | 0.78% |
| Scalar-memory wait displayed issue cost | 1.02% | 2.22% |

These are sampled counts, not whole-dispatch instruction totals. Workgroup counts, sample populations and dynamic paths differ. The durations therefore do not isolate the flag's performance effect. Displayed cost percentages are rounded and use RGP's total instruction issue latency denominator; they are not percentages of frame time.

The same C0 root entry is loaded at root+0x10 into s12:s15, with the bit31 flag in s15. At C0 offsets 0x1c0 and 0x1c4, the AFTER sign tests have 71 hits each. The readonly `s_load_b32` arms have 71 hits each, while both vector load and following `s_wait_loadcnt` rows have zero hits. BEFORE, the vector arms had 69 hits each and following wait issue intervals of 308 and 314 clocks.

The 1–2-clock issue intervals displayed on the new scalar load instructions are not complete memory latencies. Work can wait later: the corresponding AFTER branch rows show 96 and 77 clocks, and a later `s_wait_kmcnt` row shows 22 clocks. The observed change shifts data reads onto the intended memory path while retaining later synchronization and control costs.

## Current hardware activity

The AFTER selected-shader chart reports VALU 46.8%, SALU 28.6%, VMEM 3.5%, SMEM 0.5% and LDS 0%. The BEFORE values were 45.8%, 27.3%, 3.2%, 0.2% and 0%. These are per-shader chart values from different sampled wave populations; they are not whole-frame engine utilization or a controlled throughput comparison.

The remaining displayed issue-cost mix is dominated by control and register operations: s_cbranch_execz 33.93%, v_cmp_eq_i32_e64 12.15%, v_cndmask_b32_e64 11.45% and s_or_b32 9.96%. Their presence does not establish that all such work is removable or identify a whole-function dispatcher. This is a different Source from the older a982 C3/C5 investigation; no old 65.78% wait claim is transferred here.

## Capture scope and proof boundary

AFTER controller: `20261123T043607.760634Z-rgp-controller`; game: `20261123T043608.192274Z-performance`; source `64e92b9c` (runtime 61bd1e73 plus documentation). All 12 captures completed and the automatic power policy was restored. The selected file is `host_2026.11.23_04.38.33_frame4497.rgp`, 402,595,392 bytes, SHA-256 `3b9347d2c7ead16b9d85907e9d4c10d1fc56c0697c86a2451ccf24c8e742ad05`. It uses the same profile_peak, 128 MiB per-engine SQTT, instruction engine mask1 and no-SPM configuration as BEFORE. RGP reports a 58.960710 ms host-present interval, 33 queue submissions, 130 command buffers and 42.37% idle time. This is not a full guest displayed-frame measurement.

Only this AFTER profile was opened. The exact target executed and the arm gate was complete, so no further profile search was performed. RGP was closed and no live profiler process remained before returning the device for subsequent validation.

The host qualification is limited to the private Bank::Bytes C0 target for ComputeIndirect's exact argument patch `(4,12)`. The writable span, copy command, physical ownership and copy-to-shader hazards remain intact. The producer/nonaliasing and exact installed Mesa scalar-cache proof are recorded with the host change a70b4fd9. The prior [BEFORE receipt](active-indirect-c0-before.md) records the cold readonly arm. Raw shader code and complete instruction exports remain private in the controller analysis directories; this receipt retains bounded metadata and exact file hashes.

AMD's [instruction timing manual](https://gpuopen.com/manuals/rgp_manual/events_windows/) defines sampled hit counts, issue latency, instruction cost, hidden latency and per-shader functional-unit statistics. The [ISA view manual](https://gpuopen.com/manuals/rgp_manual/isa_view/) documents line navigation and expanding all basic blocks, used to retain both cold and executed arms in the complete table.
