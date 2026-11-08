//! Open-addressed host-call map from `runtime/dispatch.c`.
//!
//! Host functions live outside every module. `rt_dispatch` uses this table
//! only after the flat module table misses. The table is fixed at seal.
//! The mix that picks the first slot lives in [`hash`].

mod hash;

pub use hash::{host_hash, HOST_CALL_CAP, HOST_CALL_LIMIT};

use crate::error::Error;
use cpu::GuestFn;

/// What `rt_dispatch` tail-calls for one host address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostCallTarget {
    /// `hostfn_entry`. The slot index is `(pc - HOSTFN_BASE) / 16`.
    Entry,
    /// `return_sentinel`, registered at `RT_RET_HOST` by `hostfn_seal`.
    ReturnSentinel,
    /// A direct `rt_register_host` function. Call counts skip these.
    Direct(GuestFn),
}

#[derive(Clone, Copy)]
struct Occupant {
    addr: u64,
    target: Option<HostCallTarget>,
}

impl Occupant {
    const EMPTY: Self = Self {
        addr: 0,
        target: None,
    };
}

/// Open-addressed map of guest address to [`HostCallTarget`].
pub(crate) struct HostCallTable {
    slots: Box<[Occupant]>,
    len: u32,
    ready: bool,
}

impl HostCallTable {
    pub(crate) fn new() -> Self {
        Self {
            slots: vec![Occupant::EMPTY; HOST_CALL_CAP].into_boxed_slice(),
            len: 0,
            ready: false,
        }
    }

    pub(crate) fn mark_ready(&mut self) {
        self.ready = true;
    }

    /// `rt_register_host`.
    ///
    /// A full table reports [`Error::HostTableFull`] before the duplicate
    /// check, matching `dispatch.c`: the cap test runs first.
    pub(crate) fn register(&mut self, addr: u64, target: HostCallTarget) -> Result<(), Error> {
        if self.ready {
            return Err(Error::AlreadySealed);
        }
        if addr == 0 || addr & 3 != 0 {
            return Err(Error::BadHostEntry);
        }
        if self.len as usize >= HOST_CALL_LIMIT {
            return Err(Error::HostTableFull);
        }
        let mut index = host_hash(addr) as usize;
        for _ in 0..HOST_CALL_CAP {
            let occupant = self.slots[index];
            if occupant.addr == 0 {
                self.slots[index] = Occupant {
                    addr,
                    target: Some(target),
                };
                self.len += 1;
                return Ok(());
            }
            if occupant.addr == addr {
                return Err(Error::DuplicateHost);
            }
            index = (index + 1) & (HOST_CALL_CAP - 1);
        }
        Err(Error::HostTableFull)
    }

    /// `host_lookup`. An empty slot ends the probe. `ready` is not consulted;
    /// `rt_dispatch_lookup` applies that check itself.
    pub(crate) fn lookup(&self, addr: u64) -> Option<HostCallTarget> {
        let mut index = host_hash(addr) as usize;
        for _ in 0..HOST_CALL_CAP {
            let occupant = self.slots[index];
            if occupant.addr == addr {
                return occupant.target;
            }
            if occupant.addr == 0 {
                return None;
            }
            index = (index + 1) & (HOST_CALL_CAP - 1);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;

    #[test]
    fn collisions_probe_the_next_slot_and_stop_at_empty() {
        let mut table = HostCallTable::new();
        let first = 0x7020_0000_30;
        let second = 0x7020_0156_40;
        let absent = 0x7020_02d4_b0;
        table.register(first, HostCallTarget::Entry).unwrap();
        table
            .register(second, HostCallTarget::ReturnSentinel)
            .unwrap();
        assert_eq!(table.slots[1111].addr, first);
        assert_eq!(table.slots[1112].addr, second);
        assert_eq!(table.slots[1113].addr, 0);
        assert_eq!(table.lookup(first), Some(HostCallTarget::Entry));
        assert_eq!(table.lookup(second), Some(HostCallTarget::ReturnSentinel));
        assert_eq!(table.lookup(absent), None);
        assert_eq!(
            table.register(first, HostCallTarget::Entry),
            Err(Error::DuplicateHost)
        );
    }

    #[test]
    fn the_table_stops_at_half_capacity_before_the_duplicate_check() {
        let mut table = HostCallTable::new();
        let base = 0x70_2000_0000u64;
        assert_eq!(
            table.register(0, HostCallTarget::Entry),
            Err(Error::BadHostEntry)
        );
        assert_eq!(
            table.register(base + 1, HostCallTarget::Entry),
            Err(Error::BadHostEntry)
        );
        for i in 0..HOST_CALL_LIMIT {
            table
                .register(base + 4 * i as u64, HostCallTarget::Entry)
                .unwrap();
        }
        assert_eq!(
            table.register(base + 4 * HOST_CALL_LIMIT as u64, HostCallTarget::Entry),
            Err(Error::HostTableFull)
        );
        assert_eq!(
            table.register(base, HostCallTarget::Entry),
            Err(Error::HostTableFull)
        );
        assert_eq!(table.lookup(base), Some(HostCallTarget::Entry));
        table.mark_ready();
        assert_eq!(
            table.register(base + 8, HostCallTarget::Entry),
            Err(Error::AlreadySealed)
        );
    }
}
