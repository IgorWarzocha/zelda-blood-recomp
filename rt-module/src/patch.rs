//! Apply the generated instruction replacements to the mapped-image source.

use crate::{LayoutEntry, LoadError, bytes::read_u32, nso::NsoImage};

#[derive(Clone, Copy, Debug)]
pub struct ImagePatch {
    pub address: u64,
    pub original: u32,
    pub replacement: u32,
}

pub(crate) fn apply(
    layout: &[LayoutEntry],
    images: &mut [NsoImage],
    patches: &[ImagePatch],
) -> Result<(), LoadError> {
    let mut writes: Vec<(usize, u64, u32)> = Vec::with_capacity(patches.len());
    for patch in patches {
        let fail = |actual| LoadError::ImagePatch {
            address: patch.address,
            expected: patch.original,
            actual,
        };
        if patch.address & 3 != 0
            || writes
                .iter()
                .any(|&(index, offset, _)| layout[index].base.get() + offset == patch.address)
        {
            return Err(fail(None));
        }
        let (index, offset) = layout
            .iter()
            .enumerate()
            .find_map(|(index, entry)| {
                let offset = patch.address.checked_sub(entry.base.get())?;
                (offset.checked_add(4)? <= entry.size).then_some((index, offset))
            })
            .ok_or_else(|| fail(None))?;
        let actual = read_u32(&images[index].bytes, offset);
        if actual != Some(patch.original) {
            return Err(fail(actual));
        }
        writes.push((index, offset, patch.replacement));
    }
    // Validate the entire set first. A failure cannot leave partially patched
    // images; physical mappings and their read-only protections come later.
    for (index, offset, value) in writes {
        images[index].bytes[offset as usize..offset as usize + 4]
            .copy_from_slice(&value.to_le_bytes());
    }
    Ok(())
}
