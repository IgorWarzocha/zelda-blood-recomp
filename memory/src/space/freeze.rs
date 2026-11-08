use std::time::Instant;

use super::{Thaw, HOLD};
use crate::host::{HostState, Protect};
use crate::{Error, FreezeStats, GuestAddr, ADDRESS_LIMIT, FREEZE_SIZE, PAGE_SIZE};

impl super::AddressSpace {
    /// Make one [`FREEZE_SIZE`] region read-only until a write or [`Self::thaw`].
    ///
    /// `Ok(true)` means frozen or already frozen. `Ok(false)` means refused.
    pub fn freeze(&mut self, addr: GuestAddr) -> Result<bool, Error> {
        self.ready()?;
        let a = addr.get();
        if a & (FREEZE_SIZE - 1) != 0 || !self.watched(a, FREEZE_SIZE) {
            return Ok(false);
        }
        let region = a >> 21;
        if self.freeze.frozen.contains(&region) {
            return Ok(true);
        }
        if let Some(then) = self.freeze.thawed.get(&region) {
            if thaw_held(*then, Instant::now()) {
                return Ok(false);
            }
        }
        if !self.freeze_pages(region) {
            return Ok(false);
        }
        self.freeze.frozen.insert(region);
        self.freeze.freezes += 1;
        Ok(true)
    }

    /// Whether the [`FREEZE_SIZE`] region containing `addr` is frozen.
    pub fn frozen(&self, addr: GuestAddr) -> Result<bool, Error> {
        self.ready()?;
        let a = addr.get();
        Ok(a < ADDRESS_LIMIT && self.freeze.frozen.contains(&(a >> 21)))
    }

    /// Make frozen regions over `[addr, addr + size)` writable (`mem_thaw`).
    ///
    /// Also holds those regions thawed for five seconds, including when nothing
    /// there was frozen, so a file read still in flight can finish its store.
    pub fn thaw(&mut self, addr: GuestAddr, size: u64) -> Result<(), Error> {
        self.ready()?;
        self.thaw_range(addr.get(), size, Thaw::Mem)
    }

    /// First-write hook (`thaw_fault`). `Ok(true)` means the write should retry.
    pub fn write_fault(&mut self, addr: GuestAddr) -> Result<bool, Error> {
        self.ready()?;
        let a = addr.get();
        if a >= ADDRESS_LIMIT || !self.watched(a, 1) {
            return Ok(false);
        }
        let region = a >> 21;
        let was = self.freeze.frozen.contains(&region);
        self.thaw_region(region, Thaw::Fault)?;
        if was {
            return Ok(true);
        }
        let page = a & !(PAGE_SIZE - 1);
        let (state, _) = self.host.run(page, page + PAGE_SIZE);
        Ok(state == HostState::Committed(Protect::ReadWrite))
    }

    /// Regions frozen now, and freeze and thaw counts since the last call.
    pub fn freeze_stats(&mut self) -> Result<FreezeStats, Error> {
        self.ready()?;
        let stats = FreezeStats {
            frozen: self.freeze.frozen.len() as u64,
            freezes: std::mem::take(&mut self.freeze.freezes),
            fault_thaws: std::mem::take(&mut self.freeze.fault_thaws),
            other_thaws: std::mem::take(&mut self.freeze.mem_thaws)
                + std::mem::take(&mut self.freeze.map_thaws),
        };
        Ok(stats)
    }

    fn freeze_pages(&mut self, region: u64) -> bool {
        let mut addr = region << 21;
        let end = addr + FREEZE_SIZE;
        let mut runs = Vec::new();
        while addr < end {
            let (state, next) = self.host.run(addr, end);
            if next <= addr {
                return false;
            }
            match state {
                HostState::Committed(Protect::ReadWrite) => {
                    if runs.len() == 16 {
                        return false;
                    }
                    runs.push((addr, next));
                }
                HostState::Reserved => {}
                HostState::Free | HostState::Committed(_) => return false,
            }
            addr = next;
        }
        if runs.is_empty() {
            return false;
        }
        for (index, &(start, stop)) in runs.iter().enumerate() {
            if self
                .host
                .protect(start, stop - start, Protect::Read)
                .is_err()
            {
                for &(start, stop) in runs.iter().take(index) {
                    let _ = self.host.protect(start, stop - start, Protect::ReadWrite);
                }
                return false;
            }
        }
        true
    }

    pub(super) fn thaw_range(&mut self, addr: u64, len: u64, why: Thaw) -> Result<(), Error> {
        if len == 0 || addr >= ADDRESS_LIMIT {
            return Ok(());
        }
        let last = match addr.checked_add(len - 1) {
            Some(value) if value < ADDRESS_LIMIT => value,
            _ => ADDRESS_LIMIT - 1,
        };
        let first = addr >> 21;
        let final_region = last >> 21;
        for region in first..=final_region {
            self.thaw_region(region, why)?;
        }
        Ok(())
    }

    fn thaw_region(&mut self, region: u64, why: Thaw) -> Result<(), Error> {
        if why == Thaw::Mem {
            self.freeze.thawed.insert(region, Instant::now());
        }
        if !self.freeze.frozen.contains(&region) {
            return Ok(());
        }
        let mut addr = region << 21;
        let end = addr + FREEZE_SIZE;
        while addr < end {
            let (state, next) = self.host.run(addr, end);
            if next <= addr {
                return Err(Error::Host {
                    what: "thaw",
                    addr,
                    size: FREEZE_SIZE,
                });
            }
            if state == HostState::Committed(Protect::Read) {
                self.host
                    .protect(addr, next - addr, Protect::ReadWrite)
                    .map_err(|_| Error::Host {
                        what: "thaw",
                        addr,
                        size: next - addr,
                    })?;
            }
            addr = next;
        }
        self.freeze.frozen.remove(&region);
        match why {
            Thaw::Fault => self.freeze.fault_thaws += 1,
            Thaw::Mem => self.freeze.mem_thaws += 1,
            Thaw::Map => self.freeze.map_thaws += 1,
        }
        Ok(())
    }
}

pub(super) fn thaw_held(then: Instant, now: Instant) -> bool {
    match now.checked_duration_since(then) {
        Some(elapsed) => elapsed < HOLD,
        None => true,
    }
}
