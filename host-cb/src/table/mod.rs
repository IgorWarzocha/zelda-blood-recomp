//! Open-addressed host-call map from `runtime/dispatch.c`.
//!
//! Host functions live outside every module. `rt_dispatch` uses this table
//! only after the flat module table misses. The table is fixed at seal.
//! The mix that picks the first slot lives in [`hash`].

mod hash;

pub use hash::{HOST_CALL_CAP, HOST_CALL_LIMIT, host_hash};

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
#[derive(Clone)]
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

    pub(crate) fn addresses(&self) -> Vec<u64> {
        let mut addresses: Vec<_> = self
            .slots
            .iter()
            .filter(|slot| slot.target.is_some())
            .map(|slot| slot.addr)
            .collect();
        addresses.sort_unstable();
        addresses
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
