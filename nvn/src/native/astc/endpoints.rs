// LAS Recomp astc.c da35b83a, altered Rust port (MIT). See LICENSE.
type Color = [i32; 4];

fn luminance(l0: i32, l1: i32, a0: i32, a1: i32) -> [Color; 2] {
    [[l0, l0, l0, a0], [l1, l1, l1, a1]]
}

fn uncontract(e: &mut [Color; 2]) {
    e.swap(0, 1);
    for color in e {
        color[0] = (color[0] + color[2]) >> 1;
        color[1] = (color[1] + color[2]) >> 1;
    }
}

fn transfer(base: i32, mut delta: i32) -> (i32, i32) {
    let base = base | ((delta & 0x80) << 1);
    delta &= 0x7f;
    if delta & 0x40 != 0 {
        delta -= 0x80;
    }
    (base >> 1, delta >> 1)
}

pub(super) fn unpack(cem: u32, values: &[u8]) -> [Color; 2] {
    // All component arithmetic is signed, including delta arithmetic shifts.
    let mut v = [0i32; 8];
    for (dst, src) in v.iter_mut().zip(values) {
        *dst = i32::from(*src);
    }
    match cem {
        0 => luminance(v[0], v[1], 255, 255),
        1 => {
            let l0 = v[0] >> 2 | (v[1] & 0xc0);
            luminance(l0, (l0 + (v[1] & 0x3f)).min(255), 255, 255)
        }
        4 => luminance(v[0], v[1], v[2], v[3]),
        5 => {
            let (l0, ld) = transfer(v[0], v[1]);
            let (a0, ad) = transfer(v[2], v[3]);
            luminance(l0, (l0 + ld).clamp(0, 255), a0, (a0 + ad).clamp(0, 255))
        }
        6 | 10 => {
            let mut e = [[0; 4]; 2];
            for c in 0..3 {
                e[1][c] = v[c];
                e[0][c] = v[c] * v[3] >> 8;
            }
            if cem == 6 {
                e[0][3] = 255;
                e[1][3] = 255;
            } else {
                e[0][3] = v[4];
                e[1][3] = v[5];
            }
            e
        }
        8 | 12 => {
            let mut e = [
                [v[0], v[2], v[4], if cem == 12 { v[6] } else { 0 }],
                [v[1], v[3], v[5], if cem == 12 { v[7] } else { 0 }],
            ];
            if e[0][0] + e[0][1] + e[0][2] > e[1][0] + e[1][1] + e[1][2] {
                uncontract(&mut e);
            }
            if cem == 8 {
                e[0][3] = 255;
                e[1][3] = 255;
            }
            e
        }
        9 | 13 => {
            let mut e = [[0; 4]; 2];
            for c in 0..if cem == 13 { 4 } else { 3 } {
                let delta = v[2 * c + 1];
                e[0][c] = v[2 * c] >> 1 | (delta & 0x80);
                e[1][c] = delta >> 1 & 0x3f;
                if e[1][c] & 0x20 != 0 {
                    e[1][c] -= 0x40;
                }
            }
            let sum = e[1][0] + e[1][1] + e[1][2];
            for c in 0..4 {
                e[1][c] += e[0][c];
            }
            if sum < 0 {
                uncontract(&mut e);
            }
            for color in &mut e {
                for c in color {
                    *c = (*c).clamp(0, 255);
                }
            }
            if cem == 9 {
                e[0][3] = 255;
                e[1][3] = 255;
            }
            e
        }
        // ASTC LDR profile mandates magenta for HDR endpoint partitions.
        _ => [[255, 0, 255, 255]; 2],
    }
}
