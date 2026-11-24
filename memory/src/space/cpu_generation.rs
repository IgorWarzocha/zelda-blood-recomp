//! CPU-generation ownership independent of GPU/canonical admission.
use super::AddressSpace;
use crate::{Error, GuestAddr, host::ReadGeneration};
use std::mem::MaybeUninit;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct CpuReadGeneration {
    space: Arc<Mutex<AddressSpace>>,
    captured: Arc<ReadGeneration>,
}

impl std::fmt::Debug for CpuReadGeneration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CpuReadGeneration")
            .field("retained_len", &self.retained_len())
            .finish_non_exhaustive()
    }
}

impl CpuReadGeneration {
    /// Exact CPU-only range, admitted under one original address-space loan.
    /// Guarded, pinned, non-affine and unwatchable ranges are not candidates.
    /// Bound permanent synchronous promotion independently of live history.
    pub fn capture_cpu_owned(
        space: &Arc<Mutex<AddressSpace>>,
        addr: GuestAddr,
        size: u64,
        promotion_limit: u64,
    ) -> Result<Option<Self>, Error> {
        let captured = {
            let mut memory = space.lock().map_err(|_| lock_failure())?;
            memory.ready()?;
            memory
                .host
                .capture_cpu_owned_generation(addr.get(), size, promotion_limit)
                .map_err(|failure| Error::Host {
                    what: "CPU-owned read generation capture",
                    addr: failure.addr,
                    size: failure.size,
                })?
        };
        Ok(captured.map(|captured| Self {
            space: space.clone(),
            captured,
        }))
    }

    /// Protect exactly these scoped imported ranges, without copying payloads.
    /// Capture cuts are per protected range, not one atomic multi-page image.
    /// A CPU-owned hole may coexist with a GPU owner on an already prepared
    /// page; pool/canonical/exact GPU ownership remains the caller's proof.
    pub fn new(
        space: Arc<Mutex<AddressSpace>>,
        ranges: &[(GuestAddr, u64)],
    ) -> Result<Self, Error> {
        let raw = raw_ranges(ranges);
        let captured = {
            let mut memory = space.lock().map_err(|_| lock_failure())?;
            memory.ready()?;
            memory
                .host
                .capture_read_generation(&raw)
                .map_err(|failure| Error::Host {
                    what: "CPU read generation capture",
                    addr: failure.addr,
                    size: failure.size,
                })?
        };
        Ok(Self { space, captured })
    }

    /// Read only this capture's immutable generation. Changed pages use saved
    /// pre-write bytes; untouched pages remain protected during internal copy.
    /// Missing coverage never falls back to later guest arena contents.
    #[allow(unsafe_code)]
    pub fn read_at_capture(
        &self,
        addr: GuestAddr,
        size: u64,
    ) -> Result<Option<Arc<Vec<u8>>>, Error> {
        let count = usize::try_from(size).map_err(|_| Error::TooLarge { size })?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(count)
            .map_err(|_| Error::TooLarge { size })?;
        if self
            .read_at_capture_into(addr, &mut bytes.spare_capacity_mut()[..count])?
            .is_none()
        {
            return Ok(None);
        }
        // The original generation initialized the complete destination.
        unsafe { bytes.set_len(count) };
        Ok(Some(Arc::new(bytes)))
    }

    /// Fill the final owned destination directly from the original generation.
    /// Missing coverage never exposes a partial destination.
    #[allow(unsafe_code)]
    pub fn read_at_capture_into<'out>(
        &self,
        addr: GuestAddr,
        out: &'out mut [MaybeUninit<u8>],
    ) -> Result<Option<&'out [u8]>, Error> {
        let size = out.len() as u64;
        let failure = || Error::Host {
            what: "CPU read generation bytes",
            addr: addr.get(),
            size,
        };
        let guard = {
            let memory = self.space.lock().map_err(|_| lock_failure())?;
            if !memory
                .host
                .generation_read_valid(&self.captured, addr.get(), size)
            {
                return Ok(None);
            }
            memory.host.cpu_guard().ok_or_else(failure)?
        };
        // This token retains the address-space owner and its canonical maps.
        // Decommit and every writer preserve this generation under history
        // before changing bytes. No AddressSpace lock is needed for the copy.
        let copied = guard
            .read_generation(&self.captured, addr.get(), out)
            .map_err(|error| {
                eprintln!("memory: CPU read generation access failed: {error}");
                failure()
            })?;
        // Recheck after releasing history, preserving AddressSpace -> history
        // lock order and rejecting a watch failure during the unlocked copy.
        let memory = self.space.lock().map_err(|_| lock_failure())?;
        if !copied
            || !memory
                .host
                .generation_read_valid(&self.captured, addr.get(), size)
        {
            return Ok(None);
        }
        // Both history routes return success only for a complete copy.
        Ok(Some(unsafe {
            std::slice::from_raw_parts(out.as_ptr().cast(), out.len())
        }))
    }

    /// Exact immutable CPU capture coverage clipped to this object interval,
    /// sorted and coalesced without widening holes or constructor omissions.
    /// This reads metadata only: no current bytes, mapping/admission check or
    /// address-space lock. Consumers still prove pool and GPU ownership.
    pub fn covered_ranges(
        &self,
        addr: GuestAddr,
        size: u64,
    ) -> Result<Vec<(GuestAddr, u64)>, Error> {
        let end = addr.get().checked_add(size).ok_or(Error::Host {
            what: "CPU read generation coverage bounds",
            addr: addr.get(),
            size,
        })?;
        Ok(self
            .captured
            .covered_ranges(addr.get(), end)
            .into_iter()
            .map(|(lo, hi)| (GuestAddr::new(lo), hi - lo))
            .collect())
    }

    /// Dynamic metadata plus retained COW pages. Independent captures charge
    /// shared pages conservatively; cloning this token adds no owned payload.
    pub fn retained_len(&self) -> usize {
        size_of::<Self>().saturating_add(self.captured.retained_len())
    }

    /// Logical bytes saved before writes. Captures can share those pages.
    pub fn saved_bytes(&self) -> usize {
        self.captured.saved_bytes()
    }
}

impl AddressSpace {
    /// Sample permanent native-watch promotion and cumulative physical
    /// pre-write copies. Multiple generation owners can share one copied page.
    pub fn cpu_read_generation_usage(&self) -> Option<(u64, u64)> {
        self.host.cpu_guard()?.read_generation_usage()
    }

    /// Prepare CPU-imported GPU mappings before their first GPU use. This
    /// promotes their native watch once, retaining no guest byte payload.
    pub fn prepare_read_generations(&mut self, ranges: &[(GuestAddr, u64)]) -> Result<(), Error> {
        self.ready()?;
        self.host
            .prepare_read_generations(&raw_ranges(ranges))
            .map_err(|failure| Error::Host {
                what: "CPU read generation preparation",
                addr: failure.addr,
                size: failure.size,
            })
    }
}

fn raw_ranges(ranges: &[(GuestAddr, u64)]) -> Vec<(u64, u64)> {
    ranges
        .iter()
        .map(|&(addr, size)| (addr.get(), size))
        .collect()
}

fn lock_failure() -> Error {
    Error::Host {
        what: "CPU read generation address-space lock poisoned",
        addr: 0,
        size: 0,
    }
}
