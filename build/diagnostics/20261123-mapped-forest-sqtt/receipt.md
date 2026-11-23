# Mapped forest SQTT: executed shader and constant-load evidence

## Capture identity and limits

The mapped diagnostic ran source `802dd136cdd2b7830ca4559c2ccda8a0fad4e21f` with host PID 1707646. The controller is `build/diagnostics/20261123T014011.453876Z-rgp-controller`; its same-process map is `pipeline-map/pipelines-1707646-0.tsv`. The associated game capture is `build/diagnostics/20261123T014011.939258Z-performance`.

The controller completed with runner exit 0, no escalated stop, and the original `auto` power policy restored. These are diagnostic captures under `profile_peak`, SQTT and native pipeline statistics; they are not normal FPS measurements.

| Closed capture | Bytes | SHA256 |
| --- | ---: | --- |
| frame7153,01:45:54 | 290759566 | `6357587d1f5173eef6474a95356ec918c1311896404e435c0ed49e5e6de8e215` |
| frame7259,01:46:04 | 291194510 | `0ec1a175d0179aebc939f2b7fcc36a206dc1db6953ca3852d02b23d6860e4517` |
| frame7366,01:46:14 | 360286382 | `2bf3fa3586b3440c304c744516712093d2f02b8f523b3c685a5a47a8652c308f` |

All three captures were inventoried. The detailed event/instruction findings below are from **frame7366**, observed in official Radeon GPU Profiler 2.7.1.13. The application was closed before the next normal run. Raw profiles, original shader records, ISA exports and screenshots remain private diagnostic files; this receipt retains metadata.

A host present is not a complete guest display. The observed host interval was 70.00934 ms, with 53.09% GPU idle, 17 submissions, 194 command buffers and 3618 events, all on queue 0. This establishes substantial gaps in this interval; it does not measure whole-guest-frame occupancy or identify the CPU owner responsible for every gap. SQTT itself contributes memory traffic.

## Positive same-run executable joins

`tools/rgp-code-objects.py` reads the Mesa SQTT container and PAL ELF symbol metadata. The join uses symbol name, byte length and SHA256 of the actual executable bytes, then the current process's driver-hash map. The two selected executables match all three earlier baseline captures byte-for-byte despite changed API pipeline hashes. A pipeline inventory alone does not establish that it executed; the RGP events below do.

| Executable | Baseline API PSO | Current API PSO | Code bytes | Executable SHA256 |
| --- | --- | --- | ---: | --- |
| `_amdgpu_cs_main` | `3cd22dc05fc51bde` | `004e2522ed338b38` | 192692 | `5aa02336ed1bed7ae27426654fcd362bf251c9c46530bd7210489143f102ced6` |
| `_amdgpu_ps_main` | `9a5996aeb1f7bca6` | `416a648ca739706d` | 428540 | `d60600b4515924772283159ae5ba75923620dbdc9204eb2b70248e26754332c7` |

The CS owner is `nvn.native_compute`, native artifact `259b1d81b227027c4daa8df529811b4292497c3050df65f3d307caf635bd2426`, Source `a982c9d94c112b852c166aaae8706e6b59b3766655b56065d0de8592dd7b52a1`, original `12a5580c237655eb50f9ef5b8e04793ba8623f80cfed9cc2a6f65523e3974f08`. Its checked artifact file key is `25bb6ce4e546f1e3ac6c4dc743b45f5607a84e6007c378472445492e61ec9684`.

The PS owner is `nvn.native_graphics`, fragment artifact `b86ef602d4b5a31a04553d5e16a11a5b5a596b72bdb5f6d827d1153c9195ae18`, Source `7d0fb1375a2068347813e252d030c0fab984dca8a2e004c298973618f511fb29`, original `75b0cd7a3ffceb1416f5b8b6bdb51ad55ff44336369778c40fad4963dae9a39d`. The source link follows the mapped retained graphics recipe and request; its artifact cache file key was not needed for that link.

The current graphics recipe `3dc961e38ccbc468a899a2fc87dc998f59722c81c467bd7166729b1e0b660ab8` names fragment request `dee39e7ce4c8e9d96b9ee614995515b186e6332ab2f30e02cb53e74e92107c5c`. An older retained recipe resolves the same Source.

A driver hash identifies an owning pipeline, but RGP can split its work into a separate N/A/CS bucket. The ELF stage mapping matters: the 444-byte hardware CS under the hot graphics PSO is API `.task`, not a compute helper. The hardware CS under graphics PSO `796ea32f7c233b66` is likewise API `.task` (225488 bytes, 96 VGPRs), mapped to native task artifact `5daa9a8b563a11e90c64b9159f647c7bc02a70d265be97590b42b0f2cc18429f`. The 1108.080 µs, 3-event N/A bucket is a candidate for expensive translated task work; its individual executed-stage costs still need confirmation in the event view. N/A or hardware CS alone does not identify driver preprocessing or guest fragment work.

## Executed events in frame7366

RGP's pipeline duration is the union of overlapping event durations. It must not be reconstructed by multiplying event count by average duration.

| Current owner/PSO | Events | RGP union duration |
| --- | ---: | ---: |
| `nvn.timestamp_report`,`7a63524e94e9285e` | 435 | 1487.680 µs |
| Native CS,`004e2522ed338b38` | 1 | 733.624 µs |
| Native graphics hot PS,`416a648ca739706d` | 16 | 623.587 µs |
| Other native CS,`f9fc8c60683a6edc` | 1 | 452.346 µs |
| `nvn.sample_sum`,`8f45bbfab309ce7d` | 203 | 363.046 µs |

The timestamp/report and sample-sum totals establish many actual helper dispatches. Their logical ownership and required ordering still determine which work can be combined.

The selected native CS is event 3097, dispatch (16, 9, 12), local size (8, 8, 8): 27648 waves and 884736 threads. RGP reports 733.624 µs shader duration, 96 VGPRs, 108 SGPRs (128 allocated), 18432 B LDS, no scratch, and theoretical occupancy 13/16 waves per SIMD. The theoretical limit is not an actual occupancy measurement.

For the hot PS, selected event 3563 has a 622.971 µs API-event envelope but only 141.705 µs of fragment-shader duration. It uses 120 VGPRs, 108 SGPRs, no scratch, and a 12/16 theoretical limit. RGP analyzed only 1 of 137 fragment waves. That sample does not justify a general fragment instruction-cost conclusion.

## The compute cost is exposed constant-load latency

RGP analyzed 208 of 27648 CS waves, about 0.75%. No manual histogram range was selected. The instruction view reported per-shader functional utilization of 14.0% VALU, 26.4% SALU, 2.2% VMEM, 0.8% SMEM and 0.8% LDS. These are sampled shader-level observations, not whole-GPU utilization or memory-throughput counters.

The displayed instruction cost is the instruction's summed issue latency divided by summed issue latency for the shader. Summing rounded displayed rows gives **71.09% for `s_wait_loadcnt`**. This is not 71% of frame time, GPU idle time or memory bandwidth.

A direct adjacency classification of the actual ISA export gives:

| Immediately preceding load | Displayed cost points at following wait | Executed wait sites | Sampled wait hits |
| --- | ---: | ---: | ---: |
| C5,32-bit global load | 45.19 | 230 | 27627 |
| C3,32-bit global load | 20.59 | 102 | 8897 |
| C0,32-bit global load | 3.80 | 28 | 2772 |
| C4,32-bit global load | 0.70 | 4 | 496 |
| C0,64-bit global load | 0.14 | 1 | 124 |
| Vector-address64-bit load | 0.02 | 1 | 21 |
| No immediately adjacent global load | 0.65 | 36 | 1096 |

Thus C5 and C3 account for 65.78 displayed cost points. This classification does not assign the remaining waits to an earlier outstanding operation.

### Guest constants versus metadata

The CS entry loads private root metadata once. The root ABI and physical register lifetimes identify the active constant bases:

| Bank | Root byte offset | Retained ISA base | Last active load / first later overwrite |
| --- | ---: | --- | --- |
| C0 | 0x10 | s[12:13] | line 41476 / 41524 |
| C3 | 0x40 | s[16:17] | line 17514 / 17772 |
| C4 | 0x50 | s[20:21] | line 17288 / 17931 |
| C5 | 0x60 | s[24:25] | line 41043 / never |

This follows `ROOT_CBUF_WORD=4`,16 bytes per bank, `native_open` loading the stage root from push data, and `native_root_snapshot_open` loading the bank descriptors. Neighboring entry accesses at 0x130, 0x140 and 0x150 also match memory/image, fault and hint metadata. The hot waits therefore follow guest constant data reads through already-loaded pointers; they are not repeated directory/hint lookups.

The most expensive C3 examples read four-byte words at byte offsets 584–620. C5's active immediate offsets span 128–940. The recurring sequence is a uniform address moved to a vector register, a 32-bit `global_load`, immediate wait for load completion, then `v_readfirstlane`. The displayed loads carry `scope:SCOPE_DEV`. This describes observed lowering; it does not by itself prove which memory heap contains the bank or whether the hardware missed a particular cache.

At ISA line 14791, following C3 offset 616, the exact latency tooltip reports:

- Total 856 clocks, averaged by instruction hits.
- Pre-issue stall 0 clocks.
- Hidden by VALU 39 clocks.
- Hidden by SALU 61 clocks.

Even treating both hidden intervals as disjoint, at least 756/856 clocks (88.3%) are not hidden. Overlap would make the exposed fraction larger. The predominantly red bar corroborates an exposed load-completion stall on sampled wave slots. AMD documents that red portions are not hidden by other work, while green/yellow portions are hidden by concurrent VALU/SALU work. This is stronger evidence than the low overall VMEM activity percentage alone.

### Resulting implementation direction

The exact CS artifact has 68795 SPIR-V words and 14400 instructions. Its serialized control-flow tag is `BlockDispatch`, but inspection of the actual SourceFlow selects structured forward flow with 16 local islands. The tag alone does not establish whole-function dispatch. The sampled expensive instructions are load waits; this evidence does **not** justify replacing the source-flow plan.

The actionable candidate is a qualified constant-bank read path that exposes a true immutable/non-writable bank to the backend, allowing uniform scalar memory lowering without weakening alias or guest visibility semantics. Generic writable/aliased bank reads must preserve their existing behavior. Memory placement and actual compiler output need verification before claiming a gain. The next same-run RGP comparison should check the actual new executable and these waits, alongside an ordinary uncontended forest run.

### Qualified scalar-load legality

The exact installed Mesa 26.2.5 source permits, rather than forces, scalar lowering of qualified loads. In `src/amd/common/nir/ac_nir_lower_mem_access_bit_sizes.c`, `set_smem_access_flags` accepts global/SSBO/constant loads on ACO (lines 54–61), rejects divergent results (68–69), and requires either `nir_intrinsic_can_reorder` or `ACCESS_NON_WRITEABLE` without `ACCESS_VOLATILE` (74–76). It then adds `ACCESS_SMEM_AMD` (81). The enclosing pass performs divergence analysis first (91–107). Coherent/volatile accesses have an additional pre-GFX8 exclusion, and atomic 64-bit SSBO loads are excluded. This source file's SHA256 is `697c2d76db809c76655b03e5adf07bea6b00065d5c7d33b5a0f21b5dee3e0c90`, verified against the official release archive. A divergent address remains ineligible even if its bank is non-writable.

SPIR-V defines NonWritable as a module-level no-write promise about the backing memory; it does not assert that the memory can never change across synchronized executions. The aliasing rules do not grant nonaliasing assumptions to arbitrary converted physical-address SSA values. The proposed implementation therefore qualifies only current private byte/source publications, whose contents cannot be changed through a guest alias during the invocation. Generic guest-memory banks retain their alias-visible reader and original memory-model operands. This is a stronger ownership proof than identifying a load syntactically as a constant-buffer read. It also respects RDNA4's separate readonly scalar cache, which is not coherent with vector L1/L2 (§5.7.1.1).

Source validation establishes legality and eligibility only. The next trace must positively identify the same Source in the same run, show sampled execution of the qualified branch and its C3/C5 scalar loads, and compare sampled waits. Static presence of `s_load` instructions is insufficient because the mutable branch intentionally remains available. No execution or performance result for the proposed path is claimed in this receipt.

## Reproduction and retained evidence

The full code inventory is generated with `tools/rgp-code-objects.py`, all three closed profiles, `--pipeline-map` pointing to the same PID's TSV, and `--reference-json` pointing to the prior profile inventory. Only selected metadata is committed here:

- `target-joins.json`: current hashes, executable fingerprints and mapped owners, with process-local pointer fields removed.
- `compute-source.json`: checked selected Source/artifact identities and structural counts.
- `compute-load-wait-groups.json`: the adjacency groups above, including observed immediate offsets.

`tools/shader_scan_formats.py` now accepts the common checked prefix of TKNSPV01 and TKNSPV02. Version 2 adds an interface-tail field; the reader validates header, checksum, key and actual SPIR-V fingerprint before reading the common fields. The selected actual CS artifact was read successfully. No new shader compilation was used to manufacture this attribution.

## Primary definitions and source anchors

- AMD RGP event/instruction timing, hidden latency, sampling, instruction cost and per-shader utilization: https://gpuopen.com/manuals/rgp_manual/events_windows/
- AMD RGP pipeline duration and profiler overhead: https://gpuopen.com/manuals/rgp_manual/overview_windows/
- AMD RDNA4 ISA, scalar cache coherence and SMEM completion (§5.7.1.1): https://gpuopen.com/download/rdna4-instruction-set-architecture.pdf
- AMD ISA view/export controls: https://gpuopen.com/manuals/rgp_manual/isa_view/
- SPIR-V NonWritable and physical-pointer aliasing (§2.18.2): https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html
- Mesa SMEM eligibility in the actual release: https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/common/nir/ac_nir_lower_mem_access_bit_sizes.c
- Mesa source for the actual installed release: https://archive.mesa3d.org/mesa-26.2.5.tar.xz
- Mesa local selected-source root: `/home/igorw/.cache/zelda-tools/mesa-26.2.5-selected/mesa-26.2.5`.
- Driver statistic `Driver pipeline hash`: `src/amd/vulkan/radv_pipeline.c`; SQTT/ELF containers: `src/amd/common/ac_rgp.c`,`ac_rgp_elf_object_pack.c`,`ac_sqtt.h`.
- Repo native root ABI: `ampere-spirv/src/interface.rs`,`emit/native.rs`,`emit/native/root_snapshot.rs`; actual constant paths: `emit/native/constants*`.

A separate retention constraint was checked for the tape owner: VUID-vkCmdExecuteGeneratedCommandsEXT-preprocessAddress-11142 forbids using the same preprocess address to record another execute command. Distinct aligned subranges in one compatible allocation can reduce allocation padding, but successive execute calls cannot alias one scratch range merely because execution is ordered. Memory type, matching queried size and PREPROCESS_BUFFER usage still apply: https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdExecuteGeneratedCommandsEXT.html and https://docs.vulkan.org/refpages/latest/refpages/source/VkGeneratedCommandsInfoEXT.html .
