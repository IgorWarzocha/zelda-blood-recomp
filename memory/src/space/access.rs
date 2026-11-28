use crate::{CpuReadLoan, Error, GuestAddr};

impl super::AddressSpace {
    /// Copy `out.len()` bytes from `addr` (`plat_mem_read`).
    ///
    /// Refuses pages outside this address space before reading.
    /// A failed host copy can leave a prefix in `out`, but never faults.
    pub fn read(&self, addr: GuestAddr, out: &mut [u8]) -> Result<(), Error> {
        self.host.read_guest(addr.get(), out)
    }

    /// Actual owned, committed pages. This is not QueryMemory classification.
    pub fn readable(&self, addr: GuestAddr, size: u64) -> bool {
        self.host.is_readable(addr.get(), size)
    }

    /// Actual owned, writable pages, including committed stacks and TLS.
    pub fn writable(&self, addr: GuestAddr, size: u64) -> bool {
        self.host.is_writable(addr.get(), size)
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

    /// Store only sorted disjoint ranges of `data`, preserving all holes.
    /// All destinations are validated before any store; touched watch pages
    /// advance once for this publication rather than once per tiny byte run.
    pub fn write_ranges(
        &mut self,
        addr: GuestAddr,
        data: &[u8],
        ranges: &[std::ops::Range<usize>],
    ) -> Result<(), Error> {
        self.host
            .write_ranges(addr.get(), data, ranges)
            .map_err(|_| Error::Host {
                what: "invalid or unwritable masked store ranges",
                addr: addr.get(),
                size: data.len() as u64,
            })
    }

    /// Overlap-safe guest copy, thawing and tracking the destination stores.
    /// GPU visibility must be established before taking the address-space lock.
    pub fn move_bytes(&mut self, dst: GuestAddr, src: GuestAddr, size: u64) -> Result<(), Error> {
        if size == 0 {
            return Ok(());
        }
        if !self.readable(src, size) {
            return Err(Error::Unreadable {
                addr: src.get(),
                size,
            });
        }
        self.thaw(dst, size)?;
        self.host
            .move_bytes(dst.get(), src.get(), size)
            .map_err(|_| Error::NotWritable {
                addr: dst.get(),
                size,
            })
    }
}

impl super::AddressSpace {
    pub fn atomic_load_u32(&self, addr: GuestAddr) -> Result<u32, Error> {
        self.host
            .atomic_load_u32(addr.get())
            .map_err(|_| Error::Unreadable {
                addr: addr.get(),
                size: 4,
            })
    }

    pub fn atomic_store_u32(&mut self, addr: GuestAddr, value: u32) -> Result<(), Error> {
        self.thaw(addr, 4)?;
        self.host
            .atomic_store_u32(addr.get(), value)
            .map_err(|_| Error::NotWritable {
                addr: addr.get(),
                size: 4,
            })
    }

    pub fn atomic_add_u32(&mut self, addr: GuestAddr, value: u32) -> Result<u32, Error> {
        self.thaw(addr, 4)?;
        self.host
            .atomic_add_u32(addr.get(), value)
            .map_err(|_| Error::NotWritable {
                addr: addr.get(),
                size: 4,
            })
    }

    pub fn compare_exchange_u32(
        &mut self,
        addr: GuestAddr,
        expected: &mut u32,
        value: u32,
    ) -> Result<bool, Error> {
        self.thaw(addr, 4)?;
        self.host
            .compare_exchange_u32(addr.get(), expected, value)
            .map_err(|_| Error::NotWritable {
                addr: addr.get(),
                size: 4,
            })
    }
}

impl super::AddressSpace {
    /// Observe already CPU-readable bytes while retaining the original mapping
    /// and guard/history owner. Missing native guard support declines. This
    /// neither admits CPU pages nor freezes concurrent native CPU writes.
    pub fn diagnostic_cpu_read<T>(&self, read: impl FnOnce(&CpuReadLoan<'_>) -> T) -> Option<T> {
        self.host.diagnostic_cpu_read(read)
    }
}
