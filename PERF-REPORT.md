# Performance Report

## Environment

| Field | Value |
| --- | --- |
| Commit | `1bef4dc28` |
| Run | `20261227T193128.984354Z-performance` |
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
| Clean FPS | **102.09 ±0.12** mean, median 102.2, p10 101.2, min 100.3 (40s clean window) |
| Frame time | 9.80 ms/f |
| Frame pacing | 4181 intervals, p50 9.78 ms, p95 12.14 ms, p99 13.32 ms, max 16.2 ms (`>18 ms`: 0, `>25 ms`: 0) |
| GPU gfx | 7.82 ms/f busy (80%), bubble 1.97 ms/f |
| GPU clocks | mclk median 1258 MHz, sclk median 3257 MHz |
| Memory | VRAM 6.07 GiB, GTT 5.74 GiB, RSS peak 8.25 GiB |
| Compiles | 0 live, 0 unimplemented NVN |

## Delta vs pinned baseline

Baseline: `20261226T145703.215631Z-performance`

| Metric | Baseline | Current | Delta |
| --- | --- | --- | --- |
| FPS (clean mean) | 86.12 | 102.09 | +15.97 |
| FPS p10 | 78.18 | 101.16 | +22.98 |
| Frame time (ms/f) | 11.61 | 9.80 | -1.82 |
| GPU gfx busy (ms/f) | 9.46 | 7.82 | -1.64 |
| RSS peak (GiB) | 9.78 | 8.25 | -1.53 |
| Live compiles | 0 | 0 | 0 |

Regenerate with `zelda bench --static && zelda report`.
