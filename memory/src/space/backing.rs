use super::Thaw;
use super::place::contains;
use crate::host::Protect;
use crate::{Error, GuestAddr, PAGE_SIZE};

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

    pub(super) fn watched(&self, addr: u64, size: u64) -> bool {
        let low = self.layout.aslr.base.get();
        let alias = self.layout.alias.base.get();
        contains(low, self.block_size, addr, size)
            || contains(alias, self.layout.alias.size, addr, size)
    }
}

impl super::AddressSpace {
    /// Commit `[base, base + size)` when that span lies in the stack region.
    pub fn commit_stack(&mut self, base: GuestAddr, size: u64) -> Result<(), Error> {
        self.ready()?;
        let addr = base.get();
        if size == 0 || addr % PAGE_SIZE != 0 || size % PAGE_SIZE != 0 {
            return Err(Error::Stack);
        }
        if !contains(
            self.layout.stack.base.get(),
            self.layout.stack.size,
            addr,
            size,
        ) {
            return Err(Error::Stack);
        }
        self.commit(addr, size, "main stack")
    }
}
