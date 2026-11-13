- Captures are evidence about actual native operations. An exact shader source,
  bound descriptor alternative or successful readback does not prove a glyph,
  menu, executed descriptor selection or contribution to the final frame.
- Keep exact extent/format target selection. `TARGET=first-operation` requires
  an exact producer source, `STAGE=operation`, `AT=1`, `INPUTS=1` and `COUNT=1`.
  Record the selected draw area, attachment view format and actual native plane.
- Retain image-view specifications at native view creation. Capture absolute
  mip/layer planes within that view, never a guessed allocation-level zero plane.
  Raw bytes do not apply sampling, filtering, view swizzles or transfer decoding.
  Native BC blocks stay compressed. Already-decoded ASTC and expanded RGB native
  pixels must identify that representation and the actual native format.
- Share the 64 MiB raw-image budget, including both operation target copies.
  Bound sampled capture to eight image generations and 256 native planes. Report
  the 64-binding metadata limit, bounded plane consideration and every omission.
  Deduplicate raw planes by image, immutable generation, absolute mip and layer.
- Copy operation inputs before the draw and its target afterwards. Bind private
  tickets to their real submission and validate physical completion plus older
  shader faults before CPU observation. Source ancestry may read only unchanged
  retained generations. Missing input data remains explicitly incomplete.
- Frame-dump configuration disables persistent exact-owner image sharing from
  startup. Keep that policy visible in capture metadata. Do not remove the guard
  or treat capture runs as normal alias behaviour or performance acceptance.
