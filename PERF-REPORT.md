# Performance Report

## Environment

| Field | Value |
| --- | --- |
| Commit | `ea3b056e2` |
| Run | `20261227T004219.298479Z-performance` |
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
| Clean FPS | **103.15 ±0.46** mean, median 103.8, p10 100.2, min 96.8 (22s clean window) |
| Frame time | 9.69 ms/f |
| Frame pacing | 2373 intervals, p50 9.65 ms, p95 12.37 ms, p99 13.76 ms, max 18.4 ms (`>18 ms`: 2, `>25 ms`: 0) |
| GPU gfx | 8.09 ms/f busy (83%), bubble 1.61 ms/f |
| GPU clocks | mclk median 1258 MHz, sclk median 3214 MHz |
| Memory | VRAM 6.09 GiB, GTT 7.79 GiB, RSS peak 10.47 GiB |
| Compiles | 0 live, 0 unimplemented NVN |

## Delta vs pinned baseline

Baseline: `20261226T145703.215631Z-performance`

| Metric | Baseline | Current | Delta |
| --- | --- | --- | --- |
| FPS (clean mean) | 86.12 | 103.15 | +17.03 |
| FPS p10 | 78.18 | 100.18 | +21.99 |
| Frame time (ms/f) | 11.61 | 9.69 | -1.92 |
| GPU gfx busy (ms/f) | 9.46 | 8.09 | -1.37 |
| RSS peak (GiB) | 9.78 | 10.47 | +0.69 |
| Live compiles | 0 | 0 | 0 |

Regenerate with `zelda bench --static && zelda report`.
