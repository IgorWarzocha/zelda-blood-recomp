// LAS Recomp astc.c da35b83a, altered Rust port (MIT). See LICENSE.
use super::{
    endpoints,
    ise::{self, Bits},
    mode::{self, Mode},
    partition::Partitions,
    tables::*,
};

fn weights(b: Bits, m: &Mode) -> Result<[[i32; 80]; 2], ()> {
    let count = m.wx * m.wy;
    let mut raw = [0; 64];
    ise::decode(
        Bits(b.0.reverse_bits()),
        0,
        m.quant,
        &mut raw[..count * if m.dual { 2 } else { 1 }],
    );
    let mut grid = [[0; 80]; 2];
    for i in 0..count {
        for plane in 0..=usize::from(m.dual) {
            let value = raw[i * if m.dual { 2 } else { 1 } + plane] as usize;
            grid[plane][i] = i32::from(*WUNQ_DATA.get(WUNQ_OFF[m.quant] + value).ok_or(())?);
        }
    }
    Ok(grid)
}

struct Colors {
    ep: [[[i32; 4]; 2]; 4],
    component: Option<usize>,
}

fn colors(b: Bits, m: &Mode, count: usize, srgb: bool) -> Result<Colors, ()> {
    let mut cem = [0; 4];
    let mut below = 128 - m.wbits;
    let mut high = 0;
    if count == 1 {
        cem[0] = b.read(13, 4);
    } else {
        high = 3 * count - 4;
        below -= high;
        let enc = b.read(23, 6) | b.read(below, high) << 6;
        let base = enc & 3;
        if base == 0 {
            cem[..count].fill(enc >> 2 & 15);
            below += high;
            high = 0;
        } else {
            for (i, mode) in cem.iter_mut().enumerate().take(count) {
                *mode = (((enc >> (2 + i) & 1) + base - 1) << 2) | (enc >> (2 + count + 2 * i) & 3);
            }
        }
    }
    let values: usize = cem[..count]
        .iter()
        .map(|c| (((c >> 2) + 1) * 2) as usize)
        .sum();
    if values > 18 {
        return Err(());
    }
    let cbits = (if count == 1 { 111usize } else { 99 })
        .saturating_sub(m.wbits + high + if m.dual { 2 } else { 0 });
    let q = (4..=20)
        .rev()
        .find(|&q| ise::bitcount(values, q) <= cbits)
        .ok_or(())?;
    let mut cv = [0u8; 18];
    ise::decode(b, if count == 1 { 17 } else { 29 }, q, &mut cv[..values]);
    if q != 20 {
        for value in &mut cv[..values] {
            *value = *CUNQ_DATA.get(CUNQ_OFF[q - 4] + *value as usize).ok_or(())?;
        }
    }
    let component = if m.dual {
        Some(b.read(below - 2, 2) as usize)
    } else {
        None
    };
    let mut ep = [[[0; 4]; 2]; 4];
    let mut k = 0;
    for p in 0..count {
        let n = (((cem[p] >> 2) + 1) * 2) as usize;
        ep[p] = endpoints::unpack(cem[p], &cv[k..k + n]);
        k += n;
        for color in &mut ep[p] {
            for c in color {
                *c = if srgb { *c << 8 | 0x80 } else { *c * 257 };
            }
        }
    }
    Ok(Colors { ep, component })
}

fn axis(size: usize, grid: usize) -> [(usize, i32); 12] {
    let mut out = [(0, 0); 12];
    for (x, value) in out.iter_mut().enumerate().take(size) {
        let v = (((1024 + size / 2) / (size - 1)) * x * (grid - 1) + 32) >> 6;
        *value = (v >> 4, (v & 15) as i32);
    }
    out
}

fn render(
    b: Bits,
    m: &Mode,
    count: usize,
    bw: usize,
    bh: usize,
    colors: &Colors,
    grid: &[[i32; 80]; 2],
    out: &mut [u8; 576],
) {
    let xs = axis(bw, m.wx);
    let ys = axis(bh, m.wy);
    let ps = Partitions::new(b.read(13, 10), count);
    let small = usize::from(bw * bh < 32);
    for y in 0..bh {
        for x in 0..bw {
            let (xi, fs) = xs[x];
            let (yi, ft) = ys[y];
            let w11 = (fs * ft + 8) >> 4;
            let w10 = fs - w11;
            let w01 = ft - w11;
            let w00 = 16 - fs - ft + w11;
            let i = yi * m.wx + xi;
            let mut w = [0; 2];
            for plane in 0..=usize::from(m.dual) {
                let g = &grid[plane];
                w[plane] =
                    (g[i] * w00 + g[i + 1] * w10 + g[i + m.wx] * w01 + g[i + m.wx + 1] * w11 + 8)
                        >> 4;
            }
            let p = if count > 1 {
                ps.at(x << small, y << small)
            } else {
                0
            };
            let [e0, e1] = colors.ep[p];
            for c in 0..4 {
                let wc = w[usize::from(colors.component == Some(c))];
                out[4 * (y * bw + x) + c] = ((e0[c] * (64 - wc) + e1[c] * wc + 32) >> 14) as u8;
            }
        }
    }
}

pub(super) fn decode(
    encoded: &[u8; 16],
    bw: usize,
    bh: usize,
    srgb: bool,
    out: &mut [u8; 576],
) -> Result<(), ()> {
    let b = Bits(u128::from_le_bytes(*encoded));
    let mode = b.read(0, 11);
    if mode & 0x1ff == 0x1fc {
        if mode & 0x200 != 0 || b.read(10, 2) != 3 {
            return Err(());
        }
        let (s0, s1, t0, t1) = (
            b.read(12, 13),
            b.read(25, 13),
            b.read(38, 13),
            b.read(51, 13),
        );
        let all_ones = [s0, s1, t0, t1].iter().all(|v| *v == 0x1fff);
        if (s0 >= s1 || t0 >= t1) && !all_ones {
            return Err(());
        }
        let color = [encoded[9], encoded[11], encoded[13], encoded[15]];
        for target in out[..bw * bh * 4].chunks_exact_mut(4) {
            target.copy_from_slice(&color);
        }
        return Ok(());
    }
    let m = mode::decode(mode, bw, bh)?;
    let count = b.read(11, 2) as usize + 1;
    if m.dual && count == 4 {
        return Err(());
    }
    let grid = weights(b, &m)?;
    let colors = colors(b, &m, count, srgb)?;
    render(b, &m, count, bw, bh, &colors, &grid, out);
    Ok(())
}
