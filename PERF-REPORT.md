# Performance Report

## Environment

| Field | Value |
| --- | --- |
| Commit | `240fb81c6` |
| Run | `20261226T173123.529607Z-performance` |
| Pacing | uncapped |
| CPU | AMD Ryzen 7 5800X3D 8-Core Processor |
| GPU | Advanced Micro Devices, Inc. [AMD/ATI] Navi 48 [Radeon RX 9070/9070 XT/9070 GRE] (rev c0) |
| Driver | vulkan-radeon 1:26.3.1-3 |
| Kernel | `7.3.6-zen1-2-zen` |
| Blood | `blood 0.0.23 (#304e45c1, store vintage #ce5d0f30)` |

## Headline metrics

| Metric | Value |
| --- | --- |
| Status | DEGRADED |
| Clean FPS | **92.38 ±0.38** mean, median 92.8, p10 91.4, min 81.4 (40s clean window) |
| Frame time | 10.82 ms/f |
| Frame pacing | 3780 intervals, p50 10.72 ms, p95 13.51 ms, p99 15.11 ms, max 20.2 ms (`>18 ms`: 6, `>25 ms`: 0) |
| GPU gfx | 9.79 ms/f busy (90%), bubble 1.03 ms/f |
| GPU clocks | mclk median 772 MHz, sclk median 3230 MHz |
| Memory | VRAM 6.45 GiB, GTT 7.41 GiB, RSS peak 8.73 GiB |
| Compiles | 0 live, 0 unimplemented NVN |

## Warnings

- low GPU mclk median (772 MHz); check power profile / headless clock floor

## Delta vs pinned baseline

Baseline: `20261226T145703.215631Z-performance`

| Metric | Baseline | Current | Delta |
| --- | --- | --- | --- |
| FPS (clean mean) | 86.12 | 92.38 | +6.26 |
| FPS p10 | 78.18 | 91.36 | +13.18 |
| Frame time (ms/f) | 11.61 | 10.82 | -0.79 |
| GPU gfx busy (ms/f) | 9.46 | 9.79 | +0.33 |
| RSS peak (GiB) | 9.78 | 8.73 | -1.05 |
| Live compiles | 0 | 0 | 0 |

Regenerate with `zelda bench --static && zelda report`.
