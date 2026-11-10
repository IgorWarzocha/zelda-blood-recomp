// LAS Recomp astc.c da35b83a, altered Rust port (MIT). See LICENSE.
fn hash52(mut p: u32) -> u32 {
    p ^= p >> 15;
    p = p.wrapping_sub(p << 17);
    p = p.wrapping_add(p << 7);
    p = p.wrapping_add(p << 4);
    p ^= p >> 5;
    p = p.wrapping_add(p << 16);
    p ^= p >> 7;
    p ^= p >> 3;
    p ^= p << 6;
    p ^= p >> 17;
    p
}

pub(super) struct Partitions {
    seeds: [u32; 8],
    random: [u32; 4],
    count: usize,
}

impl Partitions {
    pub(super) fn new(seed: u32, count: usize) -> Self {
        let seed = seed + (count as u32 - 1) * 1024;
        let random = hash52(seed);
        let (sh1, sh2) = if seed & 1 != 0 {
            (
                if seed & 2 != 0 { 4 } else { 5 },
                if count == 3 { 6 } else { 5 },
            )
        } else {
            (
                if count == 3 { 6 } else { 5 },
                if seed & 2 != 0 { 4 } else { 5 },
            )
        };
        let mut seeds = [0; 8];
        for (i, value) in seeds.iter_mut().enumerate() {
            let v = random >> (4 * i) & 15;
            *value = v * v >> if i & 1 != 0 { sh2 } else { sh1 };
        }
        Self {
            seeds,
            random: [random >> 14, random >> 10, random >> 6, random >> 2],
            count,
        }
    }

    pub(super) fn at(&self, x: usize, y: usize) -> usize {
        let mut scores = [0; 4];
        for (i, score) in scores.iter_mut().enumerate().take(self.count) {
            *score =
                (self.seeds[2 * i] * x as u32 + self.seeds[2 * i + 1] * y as u32 + self.random[i])
                    & 63;
        }
        let [a, b, c, d] = scores;
        if a >= b && a >= c && a >= d {
            0
        } else if b >= c && b >= d {
            1
        } else if c >= d {
            2
        } else {
            3
        }
    }
}
