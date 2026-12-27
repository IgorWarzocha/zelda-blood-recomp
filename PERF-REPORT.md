# Performance Report

## Environment

| Field | Value |
| --- | --- |
| Commit | `3613a6d93` |
| Run | `20261227T020359.011579Z-performance` |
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
| Clean FPS | **104.99 ±0.38** mean, median 105.3, p10 102.9, min 99.6 (22s clean window) |
| Frame time | 9.52 ms/f |
| Frame pacing | 2406 intervals, p50 9.51 ms, p95 12.13 ms, p99 13.43 ms, max 17.1 ms (`>18 ms`: 0, `>25 ms`: 0) |
| GPU gfx | 8.00 ms/f busy (84%), bubble 1.52 ms/f |
| GPU clocks | mclk median 1258 MHz, sclk median 3227 MHz |
| Memory | VRAM 6.07 GiB, GTT 6.70 GiB, RSS peak 8.14 GiB |
| Compiles | 0 live, 0 unimplemented NVN |

## Delta vs pinned baseline

Baseline: `20261226T145703.215631Z-performance`

| Metric | Baseline | Current | Delta |
| --- | --- | --- | --- |
| FPS (clean mean) | 86.12 | 104.99 | +18.86 |
| FPS p10 | 78.18 | 102.94 | +24.75 |
| Frame time (ms/f) | 11.61 | 9.52 | -2.09 |
| GPU gfx busy (ms/f) | 9.46 | 8.00 | -1.46 |
| RSS peak (GiB) | 9.78 | 8.14 | -1.64 |
| Live compiles | 0 | 0 | 0 |

Regenerate with `zelda bench --static && zelda report`.
