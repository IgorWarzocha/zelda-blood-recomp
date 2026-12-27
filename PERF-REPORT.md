# Performance Report

## Environment

| Field | Value |
| --- | --- |
| Commit | `1eafea437` |
| Run | `20261227T000656.245075Z-performance` |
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
| Clean FPS | **98.35 ±0.62** mean, median 96.2, p10 92.3, min 84.0 (85s clean window) |
| Frame time | 10.17 ms/f |
| Frame pacing | 8451 intervals, p50 10.01 ms, p95 13.19 ms, p99 15.42 ms, max 74.7 ms (`>18 ms`: 23, `>25 ms`: 3) |
| GPU gfx | 8.68 ms/f busy (85%), bubble 1.49 ms/f |
| GPU clocks | mclk median 1258 MHz, sclk median 3235 MHz |
| Memory | VRAM 8.84 GiB, GTT 7.91 GiB, RSS peak 10.62 GiB |
| Compiles | 0 live, 0 unimplemented NVN |

## Delta vs pinned baseline

Baseline: `20261226T145703.215631Z-performance`

| Metric | Baseline | Current | Delta |
| --- | --- | --- | --- |
| FPS (clean mean) | 86.12 | 98.35 | +12.23 |
| FPS p10 | 78.18 | 92.27 | +14.09 |
| Frame time (ms/f) | 11.61 | 10.17 | -1.44 |
| GPU gfx busy (ms/f) | 9.46 | 8.68 | -0.78 |
| RSS peak (GiB) | 9.78 | 10.62 | +0.83 |
| Live compiles | 0 | 0 | 0 |

Regenerate with `zelda bench --static && zelda report`.
