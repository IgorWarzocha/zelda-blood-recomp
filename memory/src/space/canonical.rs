//! Internal DMA-BUF host import lease & lock-free fast-region access.
use crate::{FastRegions, GuestAddr};

impl super::AddressSpace {
    pub fn fast_regions(&self) -> FastRegions {
        self.host.fast_regions()
    }

    /// Acquire a `Shared` (`memfd`) canonical host-import lease for `[address, address + size)`.
    pub fn host_import_lease(
        &mut self,
        address: GuestAddr,
        size: u64,
        alignment: u64,
    ) -> Option<crate::HostImportLease> {
        self.ready().ok()?;
        self.host.host_import_lease(address.get(), size, alignment)
    }
}
