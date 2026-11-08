use crate::host::HostMap;
use crate::{Error, GuestAddr};

impl super::AddressSpace {
    /// Copy `out.len()` bytes from `addr` (`plat_mem_read`).
    ///
    /// Uses `process_vm_readv` on this process. Failure means the host mapping
    /// cannot be read; it does not fault. A short read can leave a prefix in `out`.
    #[allow(clippy::unused_self)]
    pub fn read(&self, addr: GuestAddr, out: &mut [u8]) -> Result<(), Error> {
        if HostMap::read(addr.get(), out) {
            Ok(())
        } else {
            Err(Error::Unreadable {
                addr: addr.get(),
                size: out.len() as u64,
            })
        }
    }

    /// Store `data` at `addr`.
    ///
    /// The bytes are written at the host pointer, as `ST8` and the `memcpy` in
    /// `stack_move` do. A page this space has not committed read-write returns
    /// [`Error::NotWritable`] instead of faulting. Thaw a frozen region first.
    pub fn write(&mut self, addr: GuestAddr, data: &[u8]) -> Result<(), Error> {
        self.host
            .write(addr.get(), data)
            .map_err(|_| Error::NotWritable {
                addr: addr.get(),
                size: data.len() as u64,
            })
    }

    /// Pages written since the last reset (`mem_written_pages`).
    ///
    /// Fills `pages` with 4 KiB addresses, at most `pages.len()`. A page past
    /// that stays reported. The range must lie in the stack/heap block or the
    /// alias region; otherwise the result is `u64::MAX`.
    ///
    /// Writes through [`Self::write`], [`Self::map`], and [`Self::unmap`] set
    /// the bit. A raw [`GuestAddr`] store does not: the C runtime sees those
    /// through the kernel write watch, which this crate does not install.
    pub fn written_pages(
        &mut self,
        addr: GuestAddr,
        size: u64,
        pages: &mut [GuestAddr],
    ) -> Result<u64, Error> {
        self.collect_written(addr.get(), size, pages, true)
    }

    /// Same as [`Self::written_pages`] without resetting the watch (`mem_written_peek`).
    pub fn written_peek(
        &mut self,
        addr: GuestAddr,
        size: u64,
        pages: &mut [GuestAddr],
    ) -> Result<u64, Error> {
        self.collect_written(addr.get(), size, pages, false)
    }

    fn collect_written(
        &mut self,
        addr: u64,
        size: u64,
        pages: &mut [GuestAddr],
        reset: bool,
    ) -> Result<u64, Error> {
        self.ready()?;
        if pages.is_empty() || size == 0 {
            return Ok(0);
        }
        if !self.watched(addr, size) {
            return Ok(u64::MAX);
        }
        let found = self
            .host
            .written(addr, size, pages.len(), reset)
            .ok_or(Error::Host {
                what: "written pages",
                addr,
                size,
            })?;
        for (slot, page) in pages.iter_mut().zip(&found) {
            *slot = GuestAddr::new(*page);
        }
        Ok(found.len() as u64)
    }
}
