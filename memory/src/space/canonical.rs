//! Internal GPU publication/capture view, separate from CPU admission.
use crate::{CpuGuard, Error, GuestAddr};

impl super::AddressSpace {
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
}
