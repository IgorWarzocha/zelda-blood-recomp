use super::place::{align_up, contains};
use super::Thaw;
use crate::host::Protect;
use crate::{Error, PAGE_SIZE};

impl super::AddressSpace {
    pub(super) fn commit(&mut self, addr: u64, len: u64, what: &'static str) -> Result<(), Error> {
        self.thaw_range(addr, len, Thaw::Map)?;
        if len == 0 {
            return Ok(());
        }
        self.host.commit(addr, len).map_err(|_| Error::Host {
            what,
            addr,
            size: len,
        })
    }

    pub(super) fn decommit(
        &mut self,
        addr: u64,
        len: u64,
        what: &'static str,
    ) -> Result<(), Error> {
        self.thaw_range(addr, len, Thaw::Map)?;
        if len == 0 {
            return Ok(());
        }
        self.host.decommit(addr, len).map_err(|_| Error::Host {
            what,
            addr,
            size: len,
        })
    }

    pub(super) fn protect(
        &mut self,
        addr: u64,
        len: u64,
        protect: Protect,
        what: &'static str,
    ) -> Result<(), Error> {
        self.thaw_range(addr, len, Thaw::Map)?;
        if len == 0 {
            return Ok(());
        }
        self.host
            .protect(addr, len, protect)
            .map_err(|_| Error::Host {
                what,
                addr,
                size: len,
            })
    }

    pub(super) fn image_bytes(&self) -> u64 {
        let mut total = 0u64;
        for module in &self.modules {
            total = total.saturating_add(module.image.size);
        }
        align_up(total, PAGE_SIZE).unwrap_or(u64::MAX)
    }

    pub(super) fn watched(&self, addr: u64, size: u64) -> bool {
        let low = self.layout.aslr.base.get();
        let alias = self.layout.alias.base.get();
        contains(low, self.block_size, addr, size)
            || contains(alias, self.layout.alias.size, addr, size)
    }
}
