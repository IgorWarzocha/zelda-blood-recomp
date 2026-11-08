//! Bit fields and the logical-immediate mask.

use crate::Unsupported;

pub(crate) fn bits(word: u32, lo: u32, n: u32) -> u32 {
    let mask = if n >= 32 { u32::MAX } else { (1u32 << n) - 1 };
    (word >> lo) & mask
}

pub(crate) fn sext(value: u32, n: u32) -> i64 {
    let value = value as i64;
    let sign = 1i64 << (n - 1);
    if (value & sign) != 0 {
        value - (1i64 << n)
    } else {
        value
    }
}

pub(crate) fn ones(n: u32) -> u64 {
    if n >= 64 {
        u64::MAX
    } else {
        (1u64 << n) - 1
    }
}

/// `0x{v:x}ull`, matching `recomp/lifter.py`.
pub fn hx(value: u64) -> String {
    format!("0x{value:x}ull")
}

fn ror(value: u64, rotate: u32, size: u32) -> u64 {
    let rotate = rotate % size;
    let value = value & ones(size);
    if rotate == 0 {
        return value;
    }
    let right = value >> rotate;
    let left = value << (size - rotate);
    (right | left) & ones(size)
}

fn replicate(value: u64, esize: u32, size: u32) -> u64 {
    let mut out = 0u64;
    let mut index = 0u32;
    while index < size {
        out |= value << index;
        index += esize;
    }
    out & ones(size)
}

/// `(wmask, tmask)` from the ARM logical-immediate expander.
pub(crate) fn decode_bit_masks(
    n: u32,
    imms: u32,
    immr: u32,
    size: u32,
    immediate: bool,
) -> Result<(u64, u64), Unsupported> {
    let x = (n << 6) | (!imms & 0x3f);
    if x == 0 {
        return Err(Unsupported::new("reserved bitmask"));
    }
    let length = 31u32 - x.leading_zeros();
    if length < 1 {
        return Err(Unsupported::new("reserved bitmask"));
    }
    let levels = ones(length) as u32;
    if immediate && (imms & levels) == levels {
        return Err(Unsupported::new("reserved bitmask"));
    }
    let s = imms & levels;
    let r = immr & levels;
    let diff = s.wrapping_sub(r) & 0x3f;
    let esize = 1u32 << length;
    let d = diff & (ones(length) as u32);
    let welem = ones(s + 1);
    let telem = ones(d + 1);
    let wmask = replicate(ror(welem, r, esize), esize, size);
    let tmask = replicate(telem, esize, size);
    Ok((wmask, tmask))
}
