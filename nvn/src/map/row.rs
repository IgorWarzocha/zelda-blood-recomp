//! One original native mapping can lend any exact contained physical range.
//! Its immutable insertion receipt proves membership in an admitted map cut.
use super::{Mapping, Owners};
use crate::{PhysicalSlice, Preparation};
use std::sync::Arc;

/// Geometry of exactly one original mapping incarnation. This grants no
/// current-byte, alias, CPU visibility or completion authority.
#[derive(Clone)]
pub struct BindingRow(pub(crate) Arc<Mapping>);

impl BindingRow {
    pub fn start(&self) -> u64 {
        self.0.start
    }

    /// Same original mapping tree and device, present by the consumer's cut,
    /// and never revoked. Unrelated insertions and removals do not reopen it.
    pub fn current(&self, device: &Preparation) -> bool {
        Arc::ptr_eq(&self.0.owner.0, &device.1.epoch.0)
            && Arc::ptr_eq(&self.0.buffer.buffer.ctx, device.context())
            && self.0.inserted <= device.mapping_cut().1
            && self.0.current()
    }

    /// A fresh requested interval borrows the original affine backing span.
    /// Refusal is not a fault: callers retain their original coverage path.
    pub fn bind(&self, device: &Preparation, guest: u64, size: u64) -> Option<PhysicalSlice> {
        if size == 0
            || guest < self.0.start
            || guest.checked_add(size)? > self.0.end
            || !self.current(device)
        {
            return None;
        }
        Some(PhysicalSlice::bound(
            self.0.buffer.slice(guest - self.0.start, size),
            Owners::One(self.0.clone()),
        ))
    }
}
