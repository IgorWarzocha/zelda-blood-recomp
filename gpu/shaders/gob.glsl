// Where a byte is in tiled memory. Coordinates are bytes, block rows and
// slices; a stride says it is not tiled.
uint packed_address(uint x, uint y, uint z, uint base, uint row_bytes, uint rows,
                    uint tile_h, uint tile_d, uint stride) {
    if (stride != 0) return base + y * stride + x;
    uint bh = 1u << tile_h, bd = 1u << tile_d;
    uint gx = (row_bytes + 63) / 64, by = (rows + 8 * bh - 1) / (8 * bh);
    uint block = 512 * bh * bd;
    return base + (z / bd) * gx * by * block + (y / (8 * bh)) * gx * block
         + (x / 64) * block + ((z % bd) * bh + (y % (8 * bh)) / 8) * 512
         + (x % 64 / 32) * 256 + (y % 8 / 4) * 128 + (x % 32 / 16) * 64
         + (y % 4 / 2) * 32 + (y % 2) * 16 + x % 16;
}
