# Performance Report

## Environment

| Field | Value |
| --- | --- |
| Commit | `a9168d8d3` |
| Run | `20261227T180135.155616Z-performance` |
| Pacing | uncapped |
| CPU | AMD Ryzen 7 5800X3D 8-Core Processor |
| GPU | Advanced Micro Devices, Inc. [AMD/ATI] Navi 48 [Radeon RX 9070/9070 XT/9070 GRE] (rev c0) |
| Driver | vulkan-radeon 1:26.3.1-3 |
| Kernel | `7.3.6-zen1-2-zen` |
| Blood | `blood 0.0.25 (store vintage #e480e909)` |

## Headline metrics

| Metric | Value |
| --- | --- |
| Status | OK |
| Clean FPS | **102.94 ±0.11** mean, median 103.0, p10 102.2, min 100.8 (40s clean window) |
| Frame time | 9.71 ms/f |
| Frame pacing | 4227 intervals, p50 9.68 ms, p95 12.09 ms, p99 13.13 ms, max 16.7 ms (`>18 ms`: 0, `>25 ms`: 0) |
| GPU gfx | 7.80 ms/f busy (80%), bubble 1.92 ms/f |
| GPU clocks | mclk median 1258 MHz, sclk median 3269 MHz |
| Memory | VRAM 6.06 GiB, GTT 5.73 GiB, RSS peak 8.20 GiB |
| Compiles | 0 live, 0 unimplemented NVN |

## Delta vs pinned baseline

Baseline: `20261226T145703.215631Z-performance`

| Metric | Baseline | Current | Delta |
| --- | --- | --- | --- |
| FPS (clean mean) | 86.12 | 102.94 | +16.82 |
| FPS p10 | 78.18 | 102.23 | +24.05 |
| Frame time (ms/f) | 11.61 | 9.71 | -1.90 |
| GPU gfx busy (ms/f) | 9.46 | 7.80 | -1.66 |
| RSS peak (GiB) | 9.78 | 8.20 | -1.59 |
| Live compiles | 0 | 0 | 0 |

Regenerate with `zelda bench --static && zelda report`.
