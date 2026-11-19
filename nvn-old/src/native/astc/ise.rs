// LAS Recomp astc.c da35b83a, altered Rust port (MIT). See LICENSE.
use super::tables::{Q_BITS, Q_QUINTS, Q_TRITS};

#[derive(Clone, Copy)]
pub(super) struct Bits(pub u128);
impl Bits {
    /// Bits beyond the 128-bit block read as zero, as required for partial ISE groups.
    pub(super) fn read(self, pos: usize, n: usize) -> u32 {
        if n == 0 || pos >= 128 {
            return 0;
        }
        ((self.0 >> pos) & ((1u128 << n) - 1)) as u32
    }
}

pub(super) fn bitcount(count: usize, q: usize) -> usize {
    count * Q_BITS[q]
        + if Q_TRITS[q] != 0 {
            (8 * count).div_ceil(5)
        } else if Q_QUINTS[q] != 0 {
            (7 * count).div_ceil(3)
        } else {
            0
        }
}

fn trits(t: u32) -> [u32; 5] {
    let mut out = [0; 5];
    let c;
    if (t >> 2 & 7) == 7 {
        c = (t >> 5 & 7) << 2 | (t & 3);
        out[4] = 2;
        out[3] = 2;
    } else {
        c = t & 0x1f;
        if (t >> 5 & 3) == 3 {
            out[4] = 2;
            out[3] = t >> 7 & 1;
        } else {
            out[4] = t >> 7 & 1;
            out[3] = t >> 5 & 3;
        }
    }
    if c & 3 == 3 {
        out[2] = 2;
        out[1] = c >> 4 & 1;
        out[0] = (c >> 3 & 1) << 1 | ((c >> 2 & 1) & !(c >> 3) & 1);
    } else if c >> 2 & 3 == 3 {
        out[2] = 2;
        out[1] = 2;
        out[0] = c & 3;
    } else {
        out[2] = c >> 4 & 1;
        out[1] = c >> 2 & 3;
        out[0] = (c >> 1 & 1) << 1 | ((c & 1) & !(c >> 1) & 1);
    }
    out
}

fn quints(q: u32) -> [u32; 3] {
    let mut out = [0; 3];
    if (q >> 1 & 3) == 3 && (q >> 5 & 3) == 0 {
        let q0 = q & 1;
        return [
            4,
            4,
            q0 << 2 | ((q >> 4 & 1) & !q0 & 1) << 1 | ((q >> 3 & 1) & !q0 & 1),
        ];
    }
    let c;
    if q >> 1 & 3 == 3 {
        out[2] = 4;
        c = (q >> 3 & 3) << 3 | (!(q >> 5) & 3) << 1 | (q & 1);
    } else {
        out[2] = q >> 5 & 3;
        c = q & 0x1f;
    }
    if c & 7 == 5 {
        out[1] = 4;
        out[0] = c >> 3 & 3;
    } else {
        out[1] = c >> 3 & 3;
        out[0] = c & 7;
    }
    out
}

/// Decode raw integer-sequence values (trit/quint << bitcount | low bits).
pub(super) fn decode(b: Bits, mut pos: usize, q: usize, out: &mut [u8]) {
    let nb = Q_BITS[q];
    let (group, counts, shifts): (usize, &[usize], &[usize]) = if Q_TRITS[q] != 0 {
        (5, &[2, 2, 1, 2, 1], &[0, 2, 4, 5, 7])
    } else if Q_QUINTS[q] != 0 {
        (3, &[3, 2, 2], &[0, 3, 5])
    } else {
        for value in out {
            *value = b.read(pos, nb) as u8;
            pos += nb;
        }
        return;
    };
    for chunk in out.chunks_mut(group) {
        let mut low = [0; 5];
        let mut encoded = 0;
        for k in 0..chunk.len() {
            low[k] = b.read(pos, nb);
            pos += nb;
            encoded |= b.read(pos, counts[k]) << shifts[k];
            pos += counts[k];
        }
        let digits = if group == 5 {
            trits(encoded)
        } else {
            let q = quints(encoded);
            [q[0], q[1], q[2], 0, 0]
        };
        for (j, value) in chunk.iter_mut().enumerate() {
            *value = (digits[j] << nb | low[j]) as u8;
        }
    }
}
