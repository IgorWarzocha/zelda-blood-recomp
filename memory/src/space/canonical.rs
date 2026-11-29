//! Internal GPU publication/capture view, separate from CPU admission.
use crate::{CpuGuard, Error, GuestAddr};

impl super::AddressSpace {
    /// Internal atomic observation after the caller's exact semantic producer
    /// and publication checks. Shares native hardware atomicity, but neither
    /// admits guest CPU access nor releases guarded pages or proves completion.
    pub fn canonical_atomic_load_u32(&self, address: GuestAddr) -> Result<u32, Error> {
        self.host
            .canonical_atomic_load_u32(address.get())
            .map_err(|_| Error::Unreadable {
                addr: address.get(),
                size: 4,
            })
    }

    pub fn cpu_guard(&self) -> Option<CpuGuard> {
        self.host.cpu_guard()
    }

    /// Revoke native access and invalidate old CPU proofs before submission.
    pub fn arm_gpu_write(&mut self, address: GuestAddr, size: u64) -> Result<u64, Error> {
        self.ready()?;
        self.host
            .arm_gpu_write(address.get(), size)
            .map_err(|_| Error::Host {
                what: "native GPU ownership guard",
                addr: address.get(),
                size,
            })
    }

    /// Read canonical backing for an internal capture/publication operation.
    /// This never admits a CPU access or establishes GPU completion.
    pub fn canonical_read(&self, address: GuestAddr, out: &mut [u8]) -> Result<(), Error> {
        if self.host.canonical_read(address.get(), out) {
            Ok(())
        } else {
            Err(Error::Unreadable {
                addr: address.get(),
                size: out.len() as u64,
            })
        }
    }

    /// Append a complete internal canonical read to owned output. Failure
    /// retains the original output length, including after a partial syscall.
    /// This has the same mapping checks and supplies no CPU/GPU admission.
    pub fn canonical_read_append(
        &self,
        address: GuestAddr,
        size: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        if self.host.canonical_read_append(address.get(), size, out) {
            Ok(())
        } else {
            Err(Error::Unreadable {
                addr: address.get(),
                size: size as u64,
            })
        }
    }

    /// Capture into a fresh upload slice without initializing it twice. A
    /// short kernel copy never returns an initialized slice to the GPU owner.
    pub fn canonical_capture<'a>(
        &self,
        address: GuestAddr,
        out: &'a mut [std::mem::MaybeUninit<u8>],
    ) -> Result<&'a [u8], Error> {
        let addr = address.get();
        let size = out.len() as u64;
        if size != 0 && !self.host.is_readable(addr, size) {
            return Err(Error::Unreadable { addr, size });
        }
        let pointer = if size == 0 {
            addr
        } else {
            self.host
                .canonical_address(addr, size)
                .map_err(|_| Error::Unreadable { addr, size })?
        };
        crate::host::HostMap::read_uninit(pointer, out).ok_or(Error::Unreadable { addr, size })
    }

    pub fn canonical_write(&mut self, address: GuestAddr, bytes: &[u8]) -> Result<(), Error> {
        self.host
            .canonical_write(address.get(), bytes)
            .map_err(|_| Error::NotWritable {
                addr: address.get(),
                size: bytes.len() as u64,
            })
    }

    pub fn canonical_write_ranges(
        &mut self,
        address: GuestAddr,
        bytes: &[u8],
        ranges: &[std::ops::Range<usize>],
    ) -> Result<(), Error> {
        self.host
            .canonical_write_ranges(address.get(), bytes, ranges)
            .map_err(|_| Error::Host {
                what: "canonical masked publication",
                addr: address.get(),
                size: bytes.len() as u64,
            })
    }

    /// Acquire a `Shared` (`memfd`) canonical host-import lease for `[address, address + size)`.
    pub fn host_import_lease(
        &mut self,
        address: GuestAddr,
        size: u64,
        alignment: u64,
        slab_size: u64,
    ) -> Option<crate::HostImportLease> {
        self.ready().ok()?;
        self.host
            .host_import_lease(address.get(), size, alignment, slab_size)
    }
}
