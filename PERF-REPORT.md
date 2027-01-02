# Performance Report

## Environment

| Field | Value |
| --- | --- |
| Commit | `7a9d8a4bc` |
| Run | `20270102T142959.695971Z-performance` |
| Pacing | uncapped |
| CPU | AMD Ryzen 7 5800X3D 8-Core Processor |
| GPU | Advanced Micro Devices, Inc. [AMD/ATI] Navi 48 [Radeon RX 9070/9070 XT/9070 GRE] (rev c0) |
| Driver | vulkan-radeon 1:26.3.1-3 |
| Kernel | `7.3.6-zen1-2-zen` |
| Blood | `blood 0.0.30 (#b47e811c, store vintage #0a10e4f8)` |

## Headline metrics

| Metric | Value |
| --- | --- |
| Status | OK |
| Clean FPS | **106.37 ±0.36** mean, median 106.8, p10 103.4, min 99.8 (40s clean window) |
| Frame time | 9.40 ms/f |
| Frame pacing | 4370 intervals, p50 9.35 ms, p95 12.45 ms, p99 13.80 ms, max 19.7 ms (`>18 ms`: 3, `>25 ms`: 0) |
| GPU gfx | 7.56 ms/f busy (80%), bubble 1.85 ms/f |
| GPU clocks | mclk median 1258 MHz, sclk median 3244 MHz |
| Memory | VRAM 8.04 GiB, GTT 5.49 GiB, RSS peak 7.22 GiB |
| Compiles | 0 live, 0 unimplemented NVN |

## Delta vs pinned baseline

Baseline: `20261226T145703.215631Z-performance`

| Metric | Baseline | Current | Delta |
| --- | --- | --- | --- |
| FPS (clean mean) | 86.12 | 106.37 | +20.25 |
| FPS p10 | 78.18 | 103.41 | +25.23 |
| Frame time (ms/f) | 11.61 | 9.40 | -2.21 |
| GPU gfx busy (ms/f) | 9.46 | 7.56 | -1.91 |
| RSS peak (GiB) | 9.78 | 7.22 | -2.56 |
| Live compiles | 0 | 0 | 0 |

Regenerate with `zelda bench --static && zelda report`.
