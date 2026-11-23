# Kokiri Forest hardware trace analysis — 23 November 2026

## Outcome

Official Radeon GPU Profiler 2.7.1.13 is installed and usable on the desktop. All three real RADV captures were opened in RGP, their event and wave views inspected, and the repeated expensive fragment pipeline exported through the supported RGP → RGA binary workflow. Hardware counters were independently decoded from the actual files into JSON and CSV.

The rendering-bearing captures show long gaps between batches and low wave occupancy during much of the graphics work. Short compute bursts can approach full occupancy. A repeated expensive fragment pipeline is a separate concrete lead. The captures do not establish that memory bandwidth is exhausted, and none is a complete guest frame.

## Scope and validity

- Runtime base: `c6f2e7ae`; diagnostic controller source: `5177f936`.
- Device: Radeon RX 9070 XT / GFX1201; RADV Mesa 26.2.5. RGP reports Ryzen 7 5800X3D, four shader engines, 64 compute units and 16 GiB VRAM.
- Controller: `build/diagnostics/20261123T002518.779696Z-rgp-controller` in the main desktop repository. Raw captures remain private under its `captures/` directory.
- Root scheduled three trigger-file captures at least ten seconds apart after the settled-forest input sequence. These are host-present intervals, shorter than the roughly 400 ms guest-frame period. They are not contiguous samples covering one guest frame.
- Root confirmed every file closed and retained its hash, then confirmed the diagnostic host ended and the original `auto` performance policy was restored.
- The diagnostic run needed an escalated stop (host SIGKILL). It is not clean-exit or normal-FPS acceptance evidence. Root separately inspected the end-of-run forest image; this receipt makes no movement or scanout claim.

## Official analyser observations

Values below are transcribed from RGP Frame summary, not inferred from application timestamp envelopes. “Idle” is RGP's GPU-idle metric. RGP's CPU-bound label is a heuristic, not proof of a particular host function.

| Capture filename suffix | RGP host interval | RGP GPU idle | Queue submissions | Command buffers | Events | Interpretation |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `frame7036.rgp` | 84.653060 ms | 72.96% | 22 | 202 | 2,506 | Several real rendering and compute bursts, then a long empty tail |
| `frame7143.rgp` | 67.765580 ms | 99.85% | 19 | 19 | 29 | Refresh-scale work: one four-vertex draw, a blit, one buffer-to-image copy, barriers |
| `frame7250.rgp` | 108.736430 ms | 59.69% | 10 | 346 | 7,488 | Several substantial rendering batches separated by long empty gaps |

All observed work is on queue index 0, classified as the graphics queue; the async-compute wave lanes are empty. Compute shaders do execute on that universal queue. This does not prove that another queue or hardware engine would improve this workload: dependencies and actual independent work must first be identified.

RGP reports profiling overhead of 110.72 MB / 1.42 GB/s for 7036, 6.94 MB / 0.21 GB/s for 7143, and 223.11 MB / 2.09 GB/s for 7250 (RGP's displayed units). These captures enable instruction tracing and counters, so their memory traffic and timing cannot be treated as uninstrumented performance.

The 7250 wave selection covering 99.91% of the wave timeline contains 450,936 waves: 162,823 compute, 281,346 pixel, and 6,767 primitive waves. RGP reports a mean wave duration of 20.295 µs, median 2.548 µs, and maximum 292.417 µs. This confirms genuine rendering in that interval. It does not convert the host interval into a whole guest frame.

## Repeated expensive fragment pipeline

The same physical pipeline appears in both rendering captures:

| Capture / event | Command | Work duration | Event envelope | Pixel waves | Primitive waves |
| --- | --- | ---: | ---: | ---: | ---: |
| 7036 / 2453 | `vkCmdDraw(1,1,0,0)` | 244.626 µs | 620.562 µs | 145 | 32 |
| 7250 / 469 | `vkCmdDraw(1,1,0,0)` | 242.774 µs | 621.944 µs | 120 | 32 |

API PSO hash: `0x9A5996AEB1F7BCA6`. RGP internal pipeline hash repeats that 64-bit value twice. Fragment API shader identifier in this process: `0x00007F49B41FB3D0`.

The exported executable `_amdgpu_ps_main` is 428,540 bytes. The RGP ISA view reaches line 88,330; copying the expanded rows produces 23,934 rows with gaps for collapsed blocks. Those display-line counts include labels and must not be called a precise instruction count. The pipeline also contains a 33,500-byte `_amdgpu_gs_main` and a 444-byte `_amdgpu_cs_main`.

For event 469, the fragment shader uses 120 allocated VGPRs and 128 allocated SGPRs (108 reported used). Its theoretical occupancy is 12 of 16 waves per SIMD. RGP analysed two of its 120 pixel waves, with latencies around 273,000 clocks. Those two waves execute 43,142 instructions in total, including 22,360 VALU, 13,334 SALU, 86 VMEM and 510 SMEM instructions. RGP's instruction-unit utilisation for this sampled shader execution is VALU 9.3%, SALU 4.9%, VMEM 0.4%, SMEM 0.2%, LDS below 0.1%. These figures are neither whole-GPU occupancy nor aggregate throughput.

The largest expanded individual instruction cost is a sample wait at 2.64%; several load waits contribute about 1% each. This evidence supports investigating generated code size, control flow and dependent work. It does not yet attribute the shader to guest code or an internal helper, or identify one instruction as the sole cause.

## Repeated expensive compute dispatch

7036 event 1999 is `vkCmdDispatch(16,9,12)`, taking 721.552 µs of work. A dispatch with the same dimensions is the largest event in 7250 at 776.128 µs. The 7036 PSO is `0x3CD22DC05FC51BDE`, with process-local CS identifier `0x00007F67B9A63730`.

The 7036 event launches 27,648 waves / 884,736 threads, corresponding to 512 threads per workgroup. It uses 96 VGPRs, 108 used / 128 allocated SGPRs and 18,432 bytes of LDS, with theoretical occupancy 13/16. Its application owner remains unproven. A diagnostic map at actual compute-pipeline creation is needed before naming it as texture decoding or any other helper.

## Hardware counter interpretation

`tools/rgp-counters.py` reads the exact Mesa SQTT 1.6 container and its derived-SPM 0.0 chunk. It validates chunk boundaries, component references, monotonic timestamps and complete payload consumption. It was exercised on all three real files. The JSON preserves counter definitions and raw component totals; CSV contains every named counter sample.

| Weighted counter | 7036 | 7143 | 7250 |
| --- | ---: | ---: | ---: |
| Instruction-cache hit | 76.68% | 31.28% | 47.69% |
| Scalar-cache hit | 95.57% | 97.69% | 86.24% |
| L0-cache hit | 84.76% | 80.26% | 85.72% |
| L2-cache hit | 90.33% | 51.74% | 90.16% |
| Memory-unit stall / driver busy denominator | 0.674% | 0.017% | 0.577% |

Cache percentages use total hits / total requests. Averaging per-sample percentages would be misleading because no-request samples are represented as zero. The near-idle capture is not directly comparable to a whole rendering frame.

Mesa derives its “Gpu Busy Cycles” component from `CPF_PERF_SEL_STAT_BUSY`: command-processor activity. It is not shader occupancy. Memory-unit busy and stall percentages using that denominator do not measure how many shader cores are occupied.

The decoded fetch-size series includes peaks above plausible external-DRAM throughput. Mesa derives it from GL2C external-request counters; these values must not be presented as achieved DRAM bandwidth without further interpretation. Local-video bytes explicitly include Infinity Cache where available. Capture traffic also contributes. Consequently this receipt does not make a bandwidth-saturation claim from these byte counters.

## Correct pipeline attribution

Exact Mesa 26.2.5 source establishes:

- `src/amd/vulkan/layers/radv_sqtt_layer.c`, `radv_fill_code_object_record`, stores the internal `struct radv_shader *` as the API shader hash. It is not the application's SPIR-V pointer or shader-module handle.
- The same source records `pipeline->pipeline_hash` in the RGP PSO correlation and both halves of the internal hash.
- `radv_GetPipelineExecutableStatisticsKHR` returns that hash as the `Driver pipeline hash` statistic, a UINT64 value. Its definition is in `src/util/shader_stats.xml` and its generated Vulkan writer in `process_shader_stats.py`.
- `CAPTURE_STATISTICS` and `CAPTURE_INTERNAL_REPRESENTATIONS` affect fields in the shader stage key, which participates in the pipeline hash. Correlate RGP and native artifact identity in the same diagnostic run; do not assume a hash remains unchanged when capture flags change.
- The final graphics hash is computed with RGP active even for GPL fast linking. Query the installed final pipeline, not an earlier library component.
- The RGP ELF contains executable ISA and AMD metadata, not application SPIR-V, NIR or source. Readelf confirmed only `.strtab`, `.text`, `.symtab` and `.note` in the exported object.

Root is extending the existing bounded native capture owner with same-run driver-hash mapping. This is the concrete next attribution step, alongside the command-retention changes addressing the measured batch gaps.

## Reproduction and retained evidence

Official suite installed in `~/.local/opt/radeon-developer-tools/RadeonDeveloperToolSuite-2026-10-02-1872`. User-local `RadeonGPUProfiler` launcher and desktop entry are installed. All dynamic dependencies resolved; no system packages were required. Actual GUI startup and real profile loading succeeded. RGA binary analysis was also launched through RGP and its exported ELF retained.

Verified exports are counter JSON/CSV, ISA text via the RGP table's select-all/copy actions, and a pipeline ELF via the documented RGP → RGA workflow. A public headless RGP event/wave export was not established. The analyser remains installed for subsequent captures.

Private files in this worktree's `build/diagnostics/20261123-forest-sqtt/` include full-resolution RGP screenshots, `frame*.counters.{json,csv}`, `frame7250-draw469-isa.txt` and `frame7250-draw469.elf`. Only bounded aggregate facts and the reader are committed. Raw game artifacts are not published.

The decoder can be used as:

    python3 tools/rgp-counters.py /path/to/capture.rgp --json counters.json --csv counters.csv

Source capture hashes and selected counter aggregates are recorded in `hardware-analysis.json` beside this receipt.

## Primary references

- [Official RGP downloads and support](https://gpuopen.com/rgp/).
- [Official suite used](https://gpuopen.com/download/RadeonDeveloperToolSuite-2026-10-02-1872.tgz), SHA256 `149647d7ccaf04f633065608969f4c44250e15e5ed87445979ac78cec3f9f02d`.
- [RGP Frame summary and profiling overhead](https://gpuopen.com/manuals/rgp_manual/overview_windows/).
- [RGP wave occupancy, counter definitions and instruction-timing limits](https://gpuopen.com/manuals/rgp_manual/events_windows/).
- [Supported RGP-to-RGA pipeline export](https://gpuopen.com/manuals/rgp_manual/rga_and_rgp_interop/).
- [Mesa tracing controls](https://docs.mesa3d.org/envvars.html).
- [Exact Mesa 26.2.5 source archive](https://archive.mesa3d.org/mesa-26.2.5.tar.xz): `ac_rgp.c`, `ac_spm.c`, `ac_rgp_elf_object_pack.c`, `radv_sqtt_layer.c`, `radv_pipeline.c`, `radv_pipeline_graphics.c`, `shader_stats.xml` and `process_shader_stats.py` were inspected.
