//! Long-lived foreign-device access to owned committed pages.
use super::{Fail, HostMap, ST_RW};

impl HostMap {
    pub(crate) fn pin(&mut self, addr: u64, len: u64) -> Result<u64, Fail> {
        let (index, first, count) = self.find_span(addr, len)?;
        if len == 0
            || self.maps[index].state[first..first + count]
                .iter()
                .any(|&state| state != ST_RW)
        {
            return Err(Fail { addr, size: len });
        }
        let id = self
            .next_pin
            .checked_add(1)
            .ok_or(Fail { addr, size: len })?;
        self.pins.insert(id, (addr, len));
        self.next_pin = id;
        Ok(id)
    }

    pub(crate) fn unpin(&mut self, id: u64) {
        self.pins.remove(&id);
    }

    pub(crate) fn pinned_overlap(&self, addr: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        let Some(end) = addr.checked_add(len) else {
            return true;
        };
        self.pins
            .values()
            .any(|&(base, size)| addr < base + size && base < end)
    }
}
