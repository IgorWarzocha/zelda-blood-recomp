//! Names and call counts recorded for registered slots.

use std::sync::atomic::Ordering;

use super::HostRegistry;
use crate::addr::{slot_index, GuestAddr, HostFnAddr, RETURN_TO_HOST_NAME};
use crate::entry::{CallCount, HostSlot};

impl HostRegistry {
    /// `hostfn_name`. [`GuestAddr::RETURN_TO_HOST`] is [`RETURN_TO_HOST_NAME`].
    /// Any other address that is not a live slot is `None`.
    pub fn name_at(&self, addr: GuestAddr) -> Option<&'static str> {
        if addr.is_return_sentinel() {
            return Some(RETURN_TO_HOST_NAME);
        }
        let index = slot_index(addr.get())?;
        self.lock().slots.get(index).map(|slot| slot.name)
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

#[cfg(test)]
mod tests {
    use super::super::testing::{fresh_cpu, nop};
    use super::super::HostRegistry;
    use crate::entry::CallCount;

    #[test]
    fn report_lists_busy_slots_first_and_skips_zeros() {
        let registry = HostRegistry::new();
        let quiet = registry.register("quiet", nop).unwrap();
        let busy = registry.register("busy", nop).unwrap();
        let once = registry.register("once", nop).unwrap();
        let also = registry.register("also", nop).unwrap();
        registry.seal().unwrap();
        let mut cpu = fresh_cpu();
        cpu.pc = busy.get().get();
        registry.dispatch(&mut cpu).unwrap();
        registry.dispatch(&mut cpu).unwrap();
        cpu.pc = also.get().get();
        registry.dispatch(&mut cpu).unwrap();
        cpu.pc = once.get().get();
        registry.dispatch(&mut cpu).unwrap();
        assert_eq!(
            registry.report(),
            vec![
                CallCount {
                    name: "busy",
                    calls: 2,
                },
                CallCount {
                    name: "once",
                    calls: 1,
                },
                CallCount {
                    name: "also",
                    calls: 1,
                },
            ]
        );
        assert_eq!(registry.slot(quiet).unwrap().calls(), 0);
    }
}
