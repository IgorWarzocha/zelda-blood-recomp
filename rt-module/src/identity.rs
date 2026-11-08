//! Every non-jump reference to `nnMain` holds the guest definition.

use crate::bytes::read_u64;
use crate::dynamic::{Dynamic, R_AARCH64_JUMP_SLOT, R_AARCH64_RELATIVE};
use crate::error::LoadError;
use crate::nso::NsoImage;
use crate::record::LayoutEntry;
use crate::resolve::Definitions;

pub(crate) fn check(
    layout: &[LayoutEntry],
    images: &[NsoImage],
    dynamics: &[Dynamic],
    defs: &Definitions,
) -> Result<(), LoadError> {
    let Some(real) = defs.get(b"nnMain") else {
        return Err(LoadError::IdentityMissing);
    };
    let mut refs = 0u64;
    for ((entry, image), dynamic) in layout.iter().zip(images).zip(dynamics) {
        for rela in dynamic.rela.iter().chain(&dynamic.jmprel) {
            if rela.reloc_type == R_AARCH64_RELATIVE || rela.reloc_type == R_AARCH64_JUMP_SLOT {
                continue;
            }
            let Some(symbol) = dynamic.symbols.get(rela.symbol as usize) else {
                continue;
            };
            if symbol.name.as_slice() != b"nnMain" {
                continue;
            }
            let actual = read_u64(&image.bytes, rela.offset)
                .ok_or(LoadError::Dynamic { name: entry.name })?;
            if actual != real {
                return Err(LoadError::IdentityMismatch {
                    name: entry.name,
                    offset: rela.offset,
                    actual,
                    expected: real,
                });
            }
            refs += 1;
        }
    }
    if refs == 0 {
        return Err(LoadError::IdentityAbsent);
    }
    Ok(())
}
