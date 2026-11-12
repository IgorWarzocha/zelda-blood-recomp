//! Names and call counts recorded for registered slots.

use std::sync::atomic::Ordering;

use super::HostRegistry;
use crate::addr::{GuestAddr, HostFnAddr, RETURN_TO_HOST_NAME, slot_index};
use crate::entry::{CallCount, HostSlot};

impl HostRegistry {
    /// Immutable dispatch addresses passed to the compiled guest boundary.
    pub fn addresses(&self) -> Vec<u64> {
        if let Some(sealed) = self.sealed.get() {
            return sealed.addresses();
        }
        self.lock().table.addresses()
    }

    /// `hostfn_name`. [`GuestAddr::RETURN_TO_HOST`] is [`RETURN_TO_HOST_NAME`].
    /// Any other address that is not a live slot is `None`.
    pub fn name_at(&self, addr: GuestAddr) -> Option<&'static str> {
        if addr.is_return_sentinel() {
            return Some(RETURN_TO_HOST_NAME);
        }
        if let Some(sealed) = self.sealed.get() {
            return sealed.name_at(addr.get());
        }
        let index = slot_index(addr.get())?;
        self.lock().slots.get(index).map(|slot| slot.name)
    }

    /// Registered slot's fixed virtual-core policy; direct host targets and
    /// unknown addresses have no slot policy. Lock-free after seal.
    pub fn blocking_at(&self, addr: GuestAddr) -> Option<bool> {
        if let Some(sealed) = self.sealed.get() {
            return sealed.blocking_at(addr.get());
        }
        let index = slot_index(addr.get())?;
        self.lock().slots.get(index).map(|slot| slot.blocking)
    }

    /// Snapshot of one registered slot, including its call count.
    pub fn slot(&self, addr: HostFnAddr) -> Option<HostSlot> {
        let inner = self.lock();
        let slot = inner.slots.get(addr.index() as usize)?;
        Some(HostSlot::recorded(
            slot.name,
            slot.function,
            nonzero_addr(slot.original),
            slot.calls.load(Ordering::Relaxed),
            slot.blocking,
        ))
    }

    /// `hostfn_calls`. Total calls across slots.
    pub fn calls(&self) -> u64 {
        self.lock().slots.iter().fold(0, |total, slot| {
            total.wrapping_add(slot.calls.load(Ordering::Relaxed))
        })
    }

    /// `hostfn_report`. Slots with a non-zero count, busiest first.
    /// Equal counts keep registration order.
    pub fn report(&self) -> Vec<CallCount> {
        let inner = self.lock();
        let mut rows = Vec::new();
        for (index, slot) in inner.slots.iter().enumerate() {
            let calls = slot.calls.load(Ordering::Relaxed);
            if calls != 0 {
                rows.push((calls, index, slot.name));
            }
        }
        rows.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.cmp(&right.1)));
        rows.into_iter()
            .map(|(calls, _, name)| CallCount { name, calls })
            .collect()
    }
}

fn nonzero_addr(addr: u64) -> Option<GuestAddr> {
    if addr == 0 {
        None
    } else {
        Some(GuestAddr::new(addr))
    }
}
