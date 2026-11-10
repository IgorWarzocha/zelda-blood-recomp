// LAS Recomp astc.c da35b83a, altered Rust port (MIT). See LICENSE.
use super::ise;

pub(super) struct Mode {
    pub wx: usize,
    pub wy: usize,
    pub dual: bool,
    pub quant: usize,
    pub wbits: usize,
}

pub(super) fn decode(m: u32, bw: usize, bh: usize) -> Result<Mode, ()> {
    let mut r = m >> 4 & 1;
    let mut h = m >> 9 & 1;
    let mut d = m >> 10 & 1;
    let a = m >> 5 & 3;
    let (wx, wy);
    if m & 3 != 0 {
        r |= (m & 3) << 1;
        let mut b = m >> 7 & 3;
        (wx, wy) = match m >> 2 & 3 {
            0 => (b + 4, a + 2),
            1 => (b + 8, a + 2),
            2 => (a + 2, b + 8),
            _ => {
                b &= 1;
                if m & 0x100 != 0 {
                    (b + 2, a + 2)
                } else {
                    (a + 2, b + 6)
                }
            }
        };
    } else {
        r |= (m >> 2 & 3) << 1;
        if m >> 2 & 3 == 0 {
            return Err(());
        }
        let b = m >> 9 & 3;
        (wx, wy) = match m >> 7 & 3 {
            0 => (12, a + 2),
            1 => (a + 2, 12),
            2 => {
                d = 0;
                h = 0;
                (a + 6, b + 6)
            }
            _ => match a {
                0 => (6, 10),
                1 => (10, 6),
                _ => return Err(()),
            },
        };
    }
    let count = (wx * wy * (d + 1)) as usize;
    let quant = (r + 6 * h).checked_sub(2).ok_or(())? as usize;
    if quant >= 12 {
        return Err(());
    }
    let wbits = ise::bitcount(count, quant);
    if count > 64 || !(24..=96).contains(&wbits) || wx as usize > bw || wy as usize > bh {
        return Err(());
    }
    Ok(Mode {
        wx: wx as usize,
        wy: wy as usize,
        dual: d != 0,
        quant,
        wbits,
    })
}
