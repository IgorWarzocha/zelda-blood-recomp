- `ZELDA_ROMFS_PROFILE=1` counts backend read chunks, not guest requests. Its
  cumulative timing excludes guest decompression, staging copies and lock waits;
  use the integrating game profile before attributing loading cost to file IO.
