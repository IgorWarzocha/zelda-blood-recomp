//! Mapping lifetime for device imports and unlocked CPU operations.
use super::{Fail, HostMap};

impl HostMap {
    /// CPU operation lifetime, independent of canonical GPU import views.
    /// Sources may be read-only and either range may cross mapping boundaries.
    pub(crate) fn pin_cpu(&mut self, addr: u64, len: u64, write: bool) -> Result<u64, Fail> {
        if len == 0
            || if write {
                !self.is_writable(addr, len)
            } else {
                !self.is_readable(addr, len)
            }
        {
            return Err(Fail { addr, size: len });
        }
        if write {
            self.invalidate_source_receipts_for(addr, addr + len, "unlocked-write-pin");
        }
        self.insert_pin(addr, len, write)
    }

    pub(crate) fn pin(&mut self, addr: u64, len: u64) -> Result<u64, Fail> {
        let (index, first, count) = self.find_span(addr, len)?;
        if len == 0 || !self.maps[index].state.allow(first, count, true) {
            return Err(Fail { addr, size: len });
        }
        // A foreign writer cannot fault through guest PTEs. Future captures
        // exclude this pin; preserve prior ones before handing out the alias.
        self.preserve_cpu_generations(addr, len)?;
        self.invalidate_source_receipts_for(addr, addr + len, "foreign-alias-pin");
        self.insert_pin(addr, len, false)
    }

    fn insert_pin(&mut self, addr: u64, len: u64, cpu_write: bool) -> Result<u64, Fail> {
        let id = self
            .next_pin
            .checked_add(1)
            .ok_or(Fail { addr, size: len })?;
        self.pins.insert(id, (addr, len, cpu_write));
        self.next_pin = id;
        Ok(id)
    }

    pub(crate) fn unpin(&mut self, id: u64) {
        self.pins.remove(&id);
    }

    pub(crate) fn pinned_overlap(&self, addr: u64, len: u64) -> bool {
        self.pinned_overlap_if(addr, len, |_| true) || self.shared_pinned_overlap(addr, len)
    }

    fn shared_pinned_overlap(&self, addr: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        let Some(end) = addr.checked_add(len) else {
            return true;
        };
        for index in self.overlapping_maps(addr, end) {
            let mapping = &self.maps[index];
            let Some(shared) = &mapping.shared else {
                continue;
            };
            let lo = addr.max(mapping.addr);
            let hi = end.min(mapping.addr + mapping.len);
            if lo < hi && shared.pinned_overlap(lo - mapping.addr, hi - lo) {
                return true;
            }
        }
        false
    }

    pub(super) fn pinned_cpu_write(&self, addr: u64, len: u64) -> bool {
        self.pinned_overlap_if(addr, len, |cpu_write| cpu_write)
    }

    fn pinned_overlap_if(&self, addr: u64, len: u64, include: impl Fn(bool) -> bool) -> bool {
        if len == 0 {
            return false;
        }
        let Some(end) = addr.checked_add(len) else {
            return true;
        };
        self.pins
            .values()
            .any(|&(base, size, cpu_write)| include(cpu_write) && addr < base + size && base < end)
    }
}
