- Keep advisory host residency separate from guest resource semantics. `WILLNEED`
  success is not physical completion; normal reads and decompression stay authoritative.
- Scene read-ahead must follow actual Banc data opens, not parameter enumeration
  (which can inspect unloaded neighbors). Resolve metadata through overlay precedence;
  never warm a base-image range that has an overlay.
- `RESTBL` entries size allocations, including overhead; they are not load-order
  manifests. Keys omit the `.zs` suffix. Keep private asset data out of source control.
- `ZELDA_SCENE_PREFETCH=1` is an unproven bounded experiment; `ZELDA_ROMFS_PROFILE=1`
  measures reads without enabling it. Evaluate in the integrating combined game run,
  not a synthetic archive benchmark. Pread timing excludes guest decompression/copies.
