//! Constructor flag decoded from the ADRP and LDR at `DT_INIT`.
//!
//! Switch 2 functions open with `PACIBSP`, which shifts that pair by one word.
//! The flag has to land in the data segment. A module without the pattern
//! records `None`.

use crate::bytes::read_u32;
use crate::error::LoadError;
use crate::record::{ModuleName, PAGE};

const PACIBSP: u32 = 0xd503_237f;

pub(crate) fn flag(
    image: &[u8],
    base: u64,
    init: Option<u64>,
    data_off: u64,
    size: u64,
    name: ModuleName,
) -> Result<Option<u64>, LoadError> {
    let Some(init_off) = init else {
        return Ok(None);
    };
    let first = read_u32(image, init_off).ok_or(LoadError::Dynamic { name })?;
    let adrp_at = if first == PACIBSP { 20 } else { 16 };
    let Some(adrp) = read_u32(image, init_off + adrp_at) else {
        return Ok(None);
    };
    if adrp & 0x9f00_0000 != 0x9000_0000 {
        return Ok(None);
    }
    let reg = adrp & 31;
    for step in [4u64, 8] {
        let Some(word) = read_u32(image, init_off + adrp_at + step) else {
            continue;
        };
        if word & 0xffc0_0000 != 0xb940_0000 || ((word >> 5) & 31) != reg {
            continue;
        }
        let raw = i64::from(((adrp >> 29) & 3) | (((adrp >> 5) & 0x7_ffff) << 2));
        let imm = (raw ^ (1 << 20)) - (1 << 20);
        let pc = base.wrapping_add(init_off).wrapping_add(adrp_at);
        let flag = (pc & !0xfff)
            .wrapping_add((imm as u64).wrapping_mul(PAGE))
            .wrapping_add(u64::from((word >> 10) & 0xfff) * 4);
        let data = base.wrapping_add(data_off);
        if flag >= data && flag < base.wrapping_add(size) {
            return Ok(Some(flag));
        }
        return Ok(None);
    }
    Ok(None)
}
