use super::place::align_up;
use super::{KCLASSES, KCOMMIT, KMIN_SHIFT};
use crate::host;
use crate::{Error, GuestAddr};

impl super::AddressSpace {
    /// Zeroed guest-visible allocation in the kernel region (`mem_kernel_alloc`).
    #[allow(unsafe_code)]
    pub fn kernel_alloc(&mut self, size: u64, align: u64) -> Result<GuestAddr, Error> {
        self.ready()?;
        if align > KCOMMIT || align & align.wrapping_sub(1) != 0 {
            return Err(Error::BadAlign { align });
        }
        let want = size.max(align);
        let class = kclass(if want == 0 { 1 } else { want }).ok_or(Error::TooLarge { size })?;
        let bytes = 1u64 << (class as u32 + KMIN_SHIFT);
        let align_to = if bytes < KCOMMIT { bytes } else { KCOMMIT };
        let region = self.layout.kernel.base.get();
        let region_end = region + self.layout.kernel.size;
        let addr = if self.kernel.free[class] != 0 {
            let found = self.kernel.free[class];
            // The next link is the first word of the freed block, as in `KFree`.
            let next = unsafe { host::load_u64(found) };
            self.kernel.free[class] = next;
            found
        } else {
            let start = if self.kernel.bump == 0 {
                region
            } else {
                self.kernel.bump
            };
            let aligned = align_up(start, align_to).ok_or(Error::Exhausted)?;
            let block_end = aligned.checked_add(bytes).ok_or(Error::Exhausted)?;
            if block_end > region_end {
                return Err(Error::Exhausted);
            }
            let mut committed = if self.kernel.committed == 0 {
                region
            } else {
                self.kernel.committed
            };
            let need = align_up(block_end, KCOMMIT).ok_or(Error::Exhausted)?;
            if need > committed {
                self.commit(committed, need - committed, "kernel region")?;
                committed = need;
            }
            self.kernel.committed = committed;
            self.kernel.bump = block_end;
            aligned
        };
        let zeros = if size == 0 { 1 } else { size };
        self.host.zero(addr, zeros).map_err(|_| Error::Host {
            what: "kernel region",
            addr,
            size: zeros,
        })?;
        Ok(GuestAddr::new(addr))
    }

    /// Return a kernel-region block (`mem_kernel_free`). Address 0 is a no-op.
    ///
    /// The block returns to the class of `size`, and the free-list link is
    /// stored in its first word. Freeing a block that was allocated with a
    /// larger alignment into this smaller class leaves the rest of that block
    /// unused, as in `memory.c`.
    #[allow(unsafe_code)]
    pub fn kernel_free(&mut self, addr: GuestAddr, size: u64) -> Result<(), Error> {
        self.ready()?;
        let raw = addr.get();
        if raw == 0 {
            return Ok(());
        }
        let region = self.layout.kernel.base.get();
        if raw.wrapping_sub(region) >= self.layout.kernel.size {
            return Err(Error::NotKernel { addr: raw });
        }
        let class = kclass(if size == 0 { 1 } else { size }).ok_or(Error::TooLarge { size })?;
        unsafe { host::store_u64(raw, self.kernel.free[class]) };
        self.kernel.free[class] = raw;
        Ok(())
    }
}

fn kclass(size: u64) -> Option<usize> {
    let mut shift = KMIN_SHIFT;
    while shift < 63 && (1u64 << shift) < size {
        shift += 1;
    }
    let class = (shift - KMIN_SHIFT) as usize;
    if class < KCLASSES {
        Some(class)
    } else {
        None
    }
}
