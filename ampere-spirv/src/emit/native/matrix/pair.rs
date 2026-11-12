//! Adjacent independent N=8 outputs share the two halves of one host N=16 tile.
use super::*;

fn overlaps(start: u32, count: u32, other: u32, other_count: u32) -> bool {
    start < other + other_count && other < start + count
}

fn compatible(first: Word, second: Word) -> Option<u8> {
    let depth = depth(first)?;
    if super::depth(second)? != depth || first.bits(24, 8) != second.bits(24, 8) {
        return None;
    }
    let dest = first.bits(16, 8);
    let next = second.bits(16, 8);
    let a = second.bits(24, 8);
    let b = second.bits(32, 8);
    let c = second.bits(64, 8);
    // The second guest instruction must see the same sources before and after
    // the first destination write. WAR aliases are safe: all sources are read
    // before either destination is exported from the shared tile.
    if overlaps(dest, 2, next, 2)
        || overlaps(dest, 2, a, u32::from(depth / 4))
        || overlaps(dest, 2, b, u32::from(depth / 8))
        || (c != 255 && overlaps(dest, 2, c, 2))
    {
        return None;
    }
    Some(depth)
}

impl Gen {
    pub(in crate::emit) fn native_cooperative_hmma_pair(
        &mut self,
        first: Word,
        second: Word,
    ) -> Result<bool, Error> {
        if !self
            .native
            .as_ref()
            .is_some_and(|native| native.matrix.is_some())
        {
            return Ok(false);
        }
        let Some(depth) = compatible(first, second) else {
            return Ok(false);
        };
        self.native_cooperative_hmma_tiles(first, Some(second), depth)?;
        Ok(true)
    }
}
