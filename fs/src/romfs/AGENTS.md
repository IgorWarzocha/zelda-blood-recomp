- `ZELDA_ROMFS_PROFILE=1` counts backend read chunks, not guest requests. Its
  cumulative timing excludes guest decompression, staging copies and lock waits;
  use the integrating game profile before attributing loading cost to file IO.
- Collapse repeated separators at mounted guest file/directory request boundaries
  only. Keep canonical-name validation strict and reject dot components/backslashes.
