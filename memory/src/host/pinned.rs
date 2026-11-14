//! Mapping lifetime for device imports and unlocked CPU operations.
use super::{Fail, HostMap, ST_RW};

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
        self.insert_pin(addr, len)
    }

    pub(crate) fn pin(&mut self, addr: u64, len: u64) -> Result<u64, Fail> {
        let (index, first, count) = self.find_span(addr, len)?;
        if len == 0
            || self.maps[index].state[first..first + count]
                .iter()
                .any(|&state| state != ST_RW)
        {
            return Err(Fail { addr, size: len });
        }
        self.insert_pin(addr, len)
    }

    fn insert_pin(&mut self, addr: u64, len: u64) -> Result<u64, Fail> {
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
