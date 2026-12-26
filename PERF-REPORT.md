# Performance Report

## Environment

| Field | Value |
| --- | --- |
| Commit | `9e42cf427` |
| Run | `20261226T165843.690166Z-performance` |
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
| Clean FPS | **92.24 ±0.10** mean, median 92.3, p10 91.3, min 90.7 (49s clean window) |
| Frame time | 10.84 ms/f |
| Frame pacing | 4565 intervals, p50 10.81 ms, p95 13.30 ms, p99 14.82 ms, max 100.5 ms (`>18 ms`: 18, `>25 ms`: 10) |
| GPU gfx | 9.74 ms/f busy (89%), bubble 1.10 ms/f |
| GPU clocks | mclk median 772 MHz, sclk median 3229 MHz |
| Memory | VRAM 6.70 GiB, GTT 7.41 GiB, RSS peak 9.47 GiB |
| Compiles | 0 live, 0 unimplemented NVN |

## Warnings

- low GPU mclk median (772 MHz); check power profile / headless clock floor

## Delta vs pinned baseline

Baseline: `20261226T145703.215631Z-performance`

| Metric | Baseline | Current | Delta |
| --- | --- | --- | --- |
| FPS (clean mean) | 86.12 | 92.24 | +6.11 |
| FPS p10 | 78.18 | 91.26 | +13.07 |
| Frame time (ms/f) | 11.61 | 10.84 | -0.77 |
| GPU gfx busy (ms/f) | 9.46 | 9.74 | +0.28 |
| RSS peak (GiB) | 9.78 | 9.47 | -0.31 |
| Live compiles | 0 | 0 | 0 |

Regenerate with `zelda bench --static && zelda report`.
