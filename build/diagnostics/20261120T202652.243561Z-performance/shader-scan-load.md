# Combined compiler activation after Load

The native NVN game installed both exact scanner targets from the checked offline cache, then consumed their compute pipelines after the movie stopped and the saved game began loading. No shader fault or device loss was reported. The run ended with exit 0. The last window still showed the loading indicator over black, so this verifies post-Load shader activation, not visible Kokiri output or gameplay.

| Original | Prior to scan changes | Verified loaded SPIR-V | Install / shader and PSO use in `game.err` |
|---|---:|---|---|
| `dec27c32`, native source `7b152a8d` | 17,033 words | 6,847 words, `fb664b3b1cced1e06f4a8a5b3d6e0c081f1d28648941cd931c6bd78ccff54c6f` | 152 / 1214–1215 |
| `480dd2c3`, native source `77486bd4` | 3,947 words | 2,757 words, `dafb1bd074c5b111f3066959707a03d8867c5f42900f4e954159845e93197524` | 237 / 1379–1380 |

The [offline trial](../20261120T172614Z-cta-native-offline/shader-scan-roll-forward.md) established what was removed: cloned directory searches and redundant scalar fault branches. The combined compiler's separate two-exit fragment control was still `Structured` at 90,680 words and retained 252 fences. Its exact fingerprint `561bff1df76dd539cd9ca2c57285b1958ee7c5dc012b810020573390a048c0fb` and the three singleton-sampler controls were prepared in the focused profile. Their use was not observed on this route.

## Exact product and boundary

- Frozen source `f112b11a8e33177739574d1c371756ba01eedc42`, a clean build of `ef162f62` plus the loop and scan changes. The integrated compiler tree is identical at main's `b9e4b308`, `8e21920b`, `94b2b453` and `bba8e436` taken together. The later ASTC change was not part of this frozen host.
- Host SHA-256 `c4a62e40cd485217e5fecf4877f01ad9f649aa0732a5d37bd6291dc70c946e63`. Compiler `f2214e7fe6d775672c0b1a2765a34e4a425117d518e18c05391ad7e419e2cacb`. Guest library SHA-256 `9bf3a9004c2e0a6d0c9b702ce441c98635e9d01a2ce6680e6cc99aa01f24c9a3`. Native-only release, Radeon RX 9070 XT, private Gamescope, FSR Quality.
- Built once on igor-server under a 10-job and 22 GiB cgroup cap. The same binary re-emitted selected real startup requests using its native startup worker, with three workers at most, 6 GiB per worker and optimizer combined, and 16 GiB aggregate. Both compute products passed `spirv-val --target-env vulkan1.4`. At startup the desktop host hit all 54 selected compute records.
- The [first run](../20261120T202332.705968Z-performance/) warmed driver and intro products but reached only the Load confirmation after cold graphics compilation shifted the input route. The second run reused the same binary and products, with three A pulses beginning 65 seconds after first present. After Load, other stage and driver jobs were still cold. The final inspected `window-166.png` showed the loading indicator. No timing comparison or visible output parity claim.
- Log SHA-256 `ba870c45b304961890d124a9c8cfef08bd73fcd4a6f0c1d290cd7e4d0db058af`. Launch manifest SHA-256 `21f87534f2e308a2e29fb891caf526ec9d4fcfd6d7fc150109abc45e9e3efaae`.
