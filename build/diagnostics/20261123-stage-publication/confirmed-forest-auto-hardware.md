# Confirmed Forest under automatic GPU power policy

Closed diagnostic observation from `20261123T080205.966236Z-performance`, source `a3ec5084627b11f7f4e272ee52952e2bb0d5d358`. This was an extended warm-up, explicitly excluded from normal FPS acceptance. The receipt makes no FPS or performance-change claim.

## Scene and observation ownership

Root's retained scene is `window-379.png`, SHA256 `6c8287a015515b076e700c06bea0d3a1992eeefcfa726af52fb2a7e50e1d97be`. The root receipt describes Link facing Saria in Kokiri Forest, with the Talk prompt, hearts and minimap, and no menu/loading screen. This is a static retained-frame observation, not proof of every frame.

The unchanged existing sampler ran after root confirmed Forest and at least 20 seconds of compile-quiet presents. It was gated to host PID **2251233**, process start time **15852160 clock ticks**. Its manual monotonic origin is **123963695336053 ns**, with wall origin **1795421311756932530 ns**. All elapsed fields use this manual origin, not first guest present.

There are **149 samples** spanning **59.877893824 seconds** between first and last sample timestamps. Metadata closes with reason `duration` and no sample flagged as overlapping owner exit. All rows report `auto`, the workload-profile text remains unchanged, and every sysfs GPU-busy observation is nonzero. There are no sensor-read errors; all firmware metrics match the decoder's supported 120-byte format1/content3 layout. Root reported controlled closure after the sampler; the retained runner result records exit0 without escalation. Automatic status alone does not verify the scene.

## Sysfs and hwmon

Sample-weighted means and linearly interpolated percentiles; frequencies are MHz and power is watts. Labels are read from the device: `sclk`, `mclk` and `PPT`.

| Reading | Median | Mean | P10 | P90 | Min–max |
|---|---:|---:|---:|---:|---:|
| GPU busy % | 54.000 | 54.302 | 50.000 | 58.000 | 30.000–94.000 |
| Memory busy % | 3.000 | 2.758 | 2.000 | 3.000 | 1.000–9.000 |
| SCLK MHz | 2082.000 | 1755.248 | 46.000 | 3241.000 | 0.000–3264.000 |
| MCLK MHz | 96.000 | 294.537 | 96.000 | 772.000 | 96.000–1258.000 |
| Average PPT W | 25.000 | 34.617 | 15.000 | 62.200 | 11.000–228.000 |

The current/default power caps remain **272 W / 330 W** in all rows. Maximum sampled PPT power is228 W. The selected DPM memory state is96 MHz in99 of149 samples. These are observations, not evidence that a cap or clock intervention would improve the workload.

## Firmware gpu_metrics, kept separate

| Field | Median | Mean | P10 | P90 | Min–max |
|---|---:|---:|---:|---:|---:|
| average_gfx_activity_percent | 34.000 | 50.403 | 3.000 | 100.000 | 0.000–100.000 |
| average_umc_activity_percent | 1.000 | 2.443 | 0.000 | 6.000 | 0.000–33.000 |
| average_gfxclk_mhz | 2082.000 | 1755.248 | 46.000 | 3241.000 | 0.000–3264.000 |
| current_gfxclk_mhz | 2082.000 | 1755.248 | 46.000 | 3241.000 | 0.000–3264.000 |
| average_uclk_mhz | 193.000 | 554.255 | 125.000 | 1538.000 | 64.000–2505.000 |
| current_uclk_mhz | 96.000 | 294.537 | 96.000 | 772.000 | 96.000–1258.000 |
| average_socket_power_w | 25.000 | 34.617 | 15.000 | 62.200 | 11.000–228.000 |

Current UCLK and average UCLK are distinct fields and are not merged. Likewise, sysfs busy and firmware average activity remain separate observations. None of these percentages measures actual memory bandwidth or shader occupancy.

## Thermal and throttle fields

| Sensor | Median °C | Mean °C | P10–P90 °C | Max °C | Critical °C |
|---|---:|---:|---:|---:|---:|
| Edge | 39.000 | 38.812 | 38.000–39.000 | 40.000 | 110.000 |
| Junction | 41.000 | 40.685 | 40.000–41.200 | 45.000 | 110.000 |
| Memory | 40.000 | 39.866 | 40.000–40.000 | 42.000 | 108.000 |

Both `throttle_status_asic` and `indep_throttle_status` are zero in all149 rows. There is no recorded throttle flag or near-critical temperature in this window; brief unsampled events are not excluded.

## Sampling cost and limits

The sensor-read section takes median **3.684 ms**, mean **4.253 ms**, P10/P90 **2.010/6.908 ms**, and maximum **10.729 ms**. Its sum is **0.633693758 s**, approximately **1.058%** of the observed span. This is wall time in the read section, not CPU utilization or the entire observer cost; JSON append and caller overhead are excluded. Mean sample separation is **404.580 ms**, range **401.886–411.066 ms**.

The observations are **device-wide**. PID/starttime gating controls the observation lifetime and does not make these counters exclusive to the game. Sensors and firmware fields are read sequentially and have different reporting semantics. This window cannot identify host-supply gaps, dependency waits or individual shader costs. It is separate from RGP profiling-clock captures and from ordinary FPS acceptance.

Raw artifacts remain in `/home/igorw/Documents/zelda-rust/build/diagnostics/20261123T080205.966236Z-performance/confirmed-forest-gpu-auto`. Their SHA256 hashes, complete manual-origin metadata and full bounded statistics are retained in `confirmed-forest-auto-hardware.json`. No raw shader code or device addresses are included.

Source owners: `tools/diagnostics/_amdgpu.py` and `tools/run-game.py`. Primary definitions: [AMDGPU clock, power and temperature sensors](https://docs.kernel.org/gpu/amdgpu/thermal.html) and [AMDGPU memory accounting](https://docs.kernel.org/gpu/amdgpu/driver-misc.html#gpu-memory-usage-information).
