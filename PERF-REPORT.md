# Performance Report

## Environment

| Field | Value |
| --- | --- |
| Commit | `471c76802` |
| Run | `20261231T205808.171547Z-performance` |
| Pacing | uncapped |
| CPU | AMD Ryzen 7 5800X3D 8-Core Processor |
| GPU | Advanced Micro Devices, Inc. [AMD/ATI] Navi 48 [Radeon RX 9070/9070 XT/9070 GRE] (rev c0) |
| Driver | vulkan-radeon 1:26.3.1-3 |
| Kernel | `7.3.6-zen1-2-zen` |
| Blood | `blood 0.0.29 (#60aab0c7, store vintage #0a10e4f8)` |

## Headline metrics

| Metric | Value |
| --- | --- |
| Status | OK |
| Clean FPS | **99.48 ±0.48** mean, median 100.0, p10 97.7, min 84.3 (40s clean window) |
| Frame time | 10.05 ms/f |
| Frame pacing | 4066 intervals, p50 9.89 ms, p95 13.64 ms, p99 15.54 ms, max 23.6 ms (`>18 ms`: 2, `>25 ms`: 0) |
| GPU gfx | 7.57 ms/f busy (75%), bubble 2.49 ms/f |
| GPU clocks | mclk median 1258 MHz, sclk median 3263 MHz |
| Memory | VRAM 8.78 GiB, GTT 4.91 GiB, RSS peak 7.19 GiB |
| Compiles | 0 live, 0 unimplemented NVN |

## Delta vs pinned baseline

Baseline: `20261226T145703.215631Z-performance`

| Metric | Baseline | Current | Delta |
| --- | --- | --- | --- |
| FPS (clean mean) | 86.12 | 99.48 | +13.35 |
| FPS p10 | 78.18 | 97.65 | +19.47 |
| Frame time (ms/f) | 11.61 | 10.05 | -1.56 |
| GPU gfx busy (ms/f) | 9.46 | 7.57 | -1.90 |
| RSS peak (GiB) | 9.78 | 7.19 | -2.59 |
| Live compiles | 0 | 0 | 0 |

Regenerate with `zelda bench --static && zelda report`.
