# Closed compute rendezvous in Kokiri Forest

The heaviest identified compute dispatches still use block dispatch. They are
real GPU work, but they do not explain the roughly 900 ms displayed frame.
The seven-dispatch foliage packet occupied about 30 ms in the warm baseline;
its three largest products accounted for most of that time. Other sampled
packets reached 14.5 ms for volume compute, 12.2 ms for draws, and 13.3 ms
for combined detiling and drawing. These are separate queue envelopes,
not estimates of the whole frame or GPU utilisation.

`3a02ae7a` lowers a closed, straight compute BSSY/BSYNC arm directly. The
explicit token proves the join, the branch predicate stays at the guest
split, and every possible outside entry is checked before collapsing the
arm. An arm with internal branches keeps the existing local dispatcher.
The branch-barrier check belongs to the actual split, not the synthetic
fallthrough at the end of a scope.

| Exact consumed product, old → new fingerprint prefix | Shape | SPIR-V switches | SPIR-V loop merges | Median dispatch envelope, ms |
|---|---|---:|---:|---:|
| Foliage op 17, `db275328` → `b9ec7629` | Indirect | 19 → 14 | 26 → 21 | 10.004 → 8.876 |
| Foliage op 14, `11ccd413` → `259d52c3` | Indirect | 15 → 12 | 27 → 24 | 8.699 → 8.307 |
| Foliage op 20, `ea1591ee` → `c83c108d` | Indirect | 18 → 13 | 25 → 20 | 8.058 → 7.468 |
| `4bdaa872` → `c7643101` | 16×9×12 | 1 → 1 | 47 → 47 | 8.962 → 8.352 |
| `e7836d7d` → `fdccea00` | 8×9×12 | 2 → 2 | 34 → 34 | 5.276 → 5.659 |
| `33f86c84` → `51f0f559` | 169×1×1 | 6 → 6 | 5 → 5 | 4.646 → 5.759 |

Two physical intervals per product per run. The exact source, typed payload and
packet operation match in each pair; barrier counts are unchanged. In the
three foliage products the largest switch operand lists also shrink:
854→834, 576→558 and 848→828 literal/label words. The seven-dispatch packet
envelopes were 29.82/30.96 ms before and 27.71/28.89 ms after. The probe did
not read GPU-produced indirect workgroup counts, so this is not a controlled
equal-work timing win. Some other dispatch envelopes increased, and the
same-geometry direct results were mixed. Keep the proved removal of PC
dispatch from these arms, not a claim of lower overall shader time.

## Capture and validation

- Before: `20261121T124146.314906Z-performance`,
  runtime `8dd463166fc64363bc0b8cdfb59526b4dec6b89b` with probe diff
  `73065c713e361bab83df2c8e2f5ccf18f11abe481fda1e6d40c209bb8f2a5d57`
  (the NVN portion of `cce98bb7`).
  Host SHA-256 `5665c3cb7e85934ffed33129e7285b40038b1ed35966d5ed7f24845171353dc4`,
  compiler `4c6845f2ebcb7d279d9c0a24c515f778d568571f875e3537a1c9655433fab560`.
- After: clean `3a02ae7a8006ebef056414b1884a5b64e07e7845`.
  Host SHA-256 `13c405774619082c15d909bbb206bd935c245bfec53a2c35dc9fda2d25b90791`,
  compiler `fbfea37626ddd4fe5baa9d62da2662dfad1cafcbb602c4cfffa9008bcded9452`.
- Both used guest library SHA-256
  `9c487c2046a98c8409d74f05bba6da5051113d24b9fb03f4b167366f6c46de37`,
  the same FSR Quality save, RX 9070 XT RADV and private Gamescope WSI, with
  native NVN and no legacy fallback. The whole causal window was armed 72 s
  after the third Load press. The warm baseline and fresh compiler generation
  differ in startup preparation, so startup time is not compared.
- The 16-second traces reported zero drops or missing results, with 4,584 and
  4,672 in-window perf samples and no lost markers. Exact accepted, calibrated
  and physically reported batches: 631 and 644, containing 3,464 and 3,452
  programs. Each side joins 152 dispatch intervals to the exact installed
  compiler artifacts (55 and 51 products). These samples do not cover the
  entire frame or mark every program for detailed operation timing.
- Four archive-eligible products also replayed on the server with the frozen
  candidate producer SHA-256
  `da4a25cea7df58589da121c5352be73a396d459526974c8f9135767c158bd5d0`.
  They passed standalone Vulkan 1.4 validation and matched the active typed
  payloads. The other shortlist entries required actual live typed variants;
  the game compiled and admitted those via the normal validator and driver.
- Both exited cleanly. The after-window images (`window-193.png` and
  `window-325.png`) show the same Kokiri Talk prompt, canopy and ground
  cover. Actual displayed completion cadence was 17 intervals at 1.077 FPS
  before and 17 at 1.088 FPS after. This diagnostic comparison establishes
  neither a frame-rate gain nor gameplay acceptance.
