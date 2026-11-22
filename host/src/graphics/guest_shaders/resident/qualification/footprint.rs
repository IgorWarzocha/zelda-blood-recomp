//! Qualification arrays only; shared source expression storage is excluded.
use super::*;
use crate::graphics::guest_shaders::footprint::Footprint;
use std::mem::{size_of, size_of_val};
const ARC: usize = 2 * size_of::<usize>();
impl Plan {
    pub(in crate::graphics::guest_shaders::resident) fn measure(&self, out: &mut Footprint) {
        if !out.private(self as *const Self as usize, size_of::<Self>() + ARC) {
            return;
        }
        out.private += self.picks.capacity() * size_of::<Pick>()
            + self
                .picks
                .iter()
                .map(|pick| pick.groups.capacity() * size_of::<usize>())
                .sum::<usize>();
        out.opaque += self.whole.len() * size_of::<usize>()
            + self.dependencies.len() * size_of::<BankWord>()
            + self.fixed.len() * (size_of::<usize>() + size_of::<BTreeSet<u32>>())
            + self
                .fixed
                .values()
                .map(|keys| keys.len() * size_of::<u32>())
                .sum::<usize>();
    }
}
impl Selector {
    pub(in crate::graphics::guest_shaders::resident) fn measure(&self, out: &mut Footprint) {
        if !out.private(self as *const Self as usize, size_of::<Self>() + ARC) {
            return;
        }
        out.private += self.groups.capacity() * size_of::<GroupSlots>()
            + self.fixed.capacity() * size_of::<usize>();
        for group in &self.groups {
            out.shared(
                group.keys.as_ptr() as usize,
                size_of_val(group.keys.as_ref()) + ARC,
                0,
            );
        }
    }
}
