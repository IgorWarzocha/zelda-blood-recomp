# Performance Report

## Environment

| Field | Value |
| --- | --- |
| Commit | `ac6eb104d` |
| Run | `20261229T035719.268309Z-performance` |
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
| Clean FPS | **97.01 ±0.18** mean, median 97.2, p10 95.1, min 94.3 (40s clean window) |
| Frame time | 10.31 ms/f |
| Frame pacing | 3984 intervals, p50 10.18 ms, p95 14.18 ms, p99 15.53 ms, max 21.7 ms (`>18 ms`: 4, `>25 ms`: 0) |
| GPU gfx | 7.65 ms/f busy (74%), bubble 2.66 ms/f |
| GPU clocks | mclk median 1258 MHz, sclk median 3258 MHz |
| Memory | VRAM 7.78 GiB, GTT 4.95 GiB, RSS peak 7.21 GiB |
| Compiles | 0 live, 0 unimplemented NVN |

## Delta vs pinned baseline

Baseline: `20261226T145703.215631Z-performance`

| Metric | Baseline | Current | Delta |
| --- | --- | --- | --- |
| FPS (clean mean) | 86.12 | 97.01 | +10.89 |
| FPS p10 | 78.18 | 95.12 | +16.94 |
| Frame time (ms/f) | 11.61 | 10.31 | -1.30 |
| GPU gfx busy (ms/f) | 9.46 | 7.65 | -1.81 |
| RSS peak (GiB) | 9.78 | 7.21 | -2.57 |
| Live compiles | 0 | 0 | 0 |

Regenerate with `zelda bench --static && zelda report`.
