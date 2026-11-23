# Captured fragment register pressure

Offline RGA analysis of exact RGP ELF binaries, 2026-11-23. The two currently expensive fragment shaders retain the same original Source, graphics request and recipe as their pre-readonly-branch counterparts, while their code and scratch requirements increase. The machine-readable receipt contains full identities and native code hashes; raw ELF/ISA and detailed live-register output remain private.

## Matched native binaries

| Fragment Source | Old → current PSO | Exact PS code bytes | Scratch bytes per wave | Allocated VGPR / SGPR | Post-allocation max live VGPR |
|---|---|---:|---:|---:|---:|
| `2e3f8c6b2a20` | `f2bc15c456d35c0c` → `f3877d72169f04f0` | 282,664 → 317,012 (+12.15%) | 768 → 1,280 | 256 / 108, unchanged | 256 → 256 |
| `e165769e06a8` | `a01e1754a72a4de2` → `65458346af6a46f6` | 342,868 → 375,456 (+9.50%) | 2,560 → 2,816 | 256 / 108, unchanged | 256 → 254 |

All four fragment executables use wave32 and no LDS. Mesa 26.2.5's SQTT exporter copies `shader->config.scratch_bytes_per_wave` into this metadata; the scratch values are **per wave**, not per thread. RGA's generic CSV spill-count field reports zero for these Mesa binaries and is not used as evidence. Scratch instructions in the exact machine code establish the actual saved words.

## Allocation changes in the actual code

| Static instruction class | Source 2e3f old → current | Source e165 old → current |
|---|---:|---:|
| `scratch_store_b32` | 6 → 10 | 19 → 21 |
| `scratch_load_b32` | 17 → 21 | 29 → 31 |
| `v_writelane_b32` | 40 → 310 | 37 → 63 |
| `v_readlane_b32` | 328 → 829 | 461 → 698 |
| `s_cmp_lt_i32` | 9 → 277 | 9 → 294 |
| `s_cbranch_scc0` | 874 → 1376 | 1065 → 1594 |
| `s_branch` | 1014 → 1554 | 1252 → 1804 |
| `s_load_b32` | 192 → 666 | 271 → 765 |
| `global_load_b32` | 437 → 638 | 461 → 663 |
| `s_wait_kmcnt` | 662 → 1030 | 873 → 1258 |
| `s_wait_loadcnt` | 1045 → 1188 | 1115 → 1273 |

Source 2e3f's entry previously saved six input words to scratch; it now saves eight, adding native v0/v1 before the main work. Two additional inner slots save v32/v33 at native PCs 0x27f60/0x27f6c and reload them at 0x43b8c/0x44a18. These are long-lived values across the large state region. Source e165 retains its nine entry slots and increases the inner saved set from ten to twelve words. The total metadata sizes include the driver's scratch-allocation alignment.

The prologue provides a direct source of added scalar state: Source 2e3f previously fetched ten bank records at root offsets 0x10 through 0xa0 with ten 96-bit scalar loads, reading address and length. The current code uses two 512-bit and one 256-bit loads for the same records, reading 40 words instead of 30, including each fourth flags word. Alternate address/load paths also survive in the executable. New scalar-to-vector lane saves and restores appear in directory/address validation before the main state merge; they protect address and validation temporaries as the enlarged bank state remains live. This is a wider allocation effect than the cost of one branch instruction.

The new load shape is explicit in the machine code: a sign test selects `s_load_b32` or `global_load_b32` followed by `v_readfirstlane_b32`, then merges the result. One Source 2e3f instance occupies PCs 0xac20 through 0xaca0 and reads byte offset 0x50. The source owner is `ampere-spirv/src/emit/native/constants/immutable.rs::native_cbuf_read`, which builds the flag test, both paths and an SSA merge.

## Where pressure peaks

The maximum live VGPR region already exists in the old shader. Source 2e3f's corresponding selector comparison is at old/current PCs 0x3d6b8/0x45b54 (literal 0x3ba); Source e165's is at 0x4a864/0x52674 (literal 0x64f). Both are followed by a large bank of conditional register merges. They are not new readonly-load merges. RGA computes liveness after allocation and spilling, so an unchanged or lower maximum is compatible with additional spills. It does not measure the original unsatisfied register demand.

The evidence supports a specific hypothesis: retaining extra bank flags and both load paths alters global allocation and increases spill/restore work. It does not isolate that cause from every compiler decision. Compiling the same original admitted bank mask through the existing specialization owner can remove an unnecessary arm before allocation; that exact artifact comparison is the next gate. Mutable alias-visible banks must retain their conservative path, and all publication/copy dependencies remain in force.

## Executed relevance and limits

In current frame 4497, Source 2e3f's PSO has 23 events and 6.684455 ms pipeline-union work. Selected DrawIndexed event 473 lasts 978.068 µs and has the same work duration, with 10,159 fragment waves, 241,866 shaded pixels and theoretical fragment occupancy 5/16. Source e165's PSO has 436 events and 4.645354 ms pipeline-union work. Thus these are current executed shaders rather than only installed artifacts.

The selected fragment event has no instruction-timed PS waves under the SE0-only trace, so this receipt assigns no sampled spill cost. Old matching PSOs were recovered as installed exact binaries, but no matching old executed workload/timing has been paired. Static instruction counts are not execution frequencies. The captures span different host-present intervals, not complete matched guest frames, and cannot explain the ordinary FPS delta by themselves. The earlier compute C0 branch comparison used the same post-change binary and did not test this compilation expansion.

## Reproduction and sources

`tools/rgp-code-objects.py` parsed the actual captures and validated their ELF code objects. Each selected PS symbol hash was checked before exporting the exact ELF. RGA 2.15.0.30 then used binary mode (`-s bin --co ... --isa ... --analysis ... --livereg ... --verbose`), detecting gfx1201 and invoking SHAE 3.2.0 for wave32 liveness. All four analyses completed successfully without driver compilation or a GPU workload. The source/request joins use the existing `tools/shader_scan_formats.py` reader and each capture's own pipeline map.

Primary references: [AMD occupancy and worst-case allocation](https://gpuopen.com/learn/occupancy-explained/), [RGA live-register analysis](https://gpuopen.com/learn/live-vgpr-analysis-radeon-gpu-analyzer/), [RGP/RGA exact-binary interop](https://gpuopen.com/manuals/rgp_manual/rga_and_rgp_interop/), [RGA modes](https://gpuopen.com/manuals/rga_manual/help_manual/), and [RGP event and wave measurements](https://gpuopen.com/manuals/rgp_manual/events_windows/).
