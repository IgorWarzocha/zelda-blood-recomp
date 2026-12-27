# Performance Report

## Environment

| Field | Value |
| --- | --- |
| Commit | `4b5eeb5a0` |
| Run | `20261227T121218.408234Z-performance` |
| Pacing | uncapped |
| CPU | AMD Ryzen 7 5800X3D 8-Core Processor |
| GPU | Advanced Micro Devices, Inc. [AMD/ATI] Navi 48 [Radeon RX 9070/9070 XT/9070 GRE] (rev c0) |
| Driver | vulkan-radeon 1:26.3.1-3 |
| Kernel | `7.3.6-zen1-2-zen` |
| Blood | `blood 0.0.24 (store vintage #e480e909)` |

## Headline metrics

| Metric | Value |
| --- | --- |
| Status | OK |
| Clean FPS | **108.13 ±0.30** mean, median 108.7, p10 106.9, min 100.9 (40s clean window) |
| Frame time | 9.25 ms/f |
| Frame pacing | 4427 intervals, p50 9.21 ms, p95 11.75 ms, p99 12.96 ms, max 18.3 ms (`>18 ms`: 1, `>25 ms`: 0) |
| GPU gfx | 7.80 ms/f busy (84%), bubble 1.45 ms/f |
| GPU clocks | mclk median 1258 MHz, sclk median 3239 MHz |
| Memory | VRAM 6.08 GiB, GTT 6.70 GiB, RSS peak 8.22 GiB |
| Compiles | 0 live, 0 unimplemented NVN |

## Delta vs pinned baseline

Baseline: `20261226T145703.215631Z-performance`

| Metric | Baseline | Current | Delta |
| --- | --- | --- | --- |
| FPS (clean mean) | 86.12 | 108.13 | +22.00 |
| FPS p10 | 78.18 | 106.90 | +28.72 |
| Frame time (ms/f) | 11.61 | 9.25 | -2.36 |
| GPU gfx busy (ms/f) | 9.46 | 7.80 | -1.67 |
| RSS peak (GiB) | 9.78 | 8.22 | -1.56 |
| Live compiles | 0 | 0 | 0 |

Regenerate with `zelda bench --static && zelda report`.
