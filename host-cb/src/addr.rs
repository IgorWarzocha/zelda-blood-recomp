//! Synthetic host-function window (`RT_HOSTFN_BASE` in `runtime/host.h`).

use crate::error::Error;

/// Guest address. In this runtime it equals the host address.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestAddr(u64);

impl GuestAddr {
    /// `x30` sentinel inside the host-function window (`RT_RET_HOST`).
    /// A guest jump here is fatal. It is not a registered slot.
    pub const RETURN_TO_HOST: Self = Self(0x7020_0ff000);

    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    pub const fn is_return_sentinel(self) -> bool {
        self.0 == Self::RETURN_TO_HOST.0
    }
}

/// Name `hostfn_name` returns for [`GuestAddr::RETURN_TO_HOST`].
pub const RETURN_TO_HOST_NAME: &str = "<return to host>";

/// Start of the synthetic host-function window (`RT_HOSTFN_BASE`).
pub const HOSTFN_BASE: GuestAddr = GuestAddr::new(0x70_2000_0000);

/// Byte length of that window (`RT_HOSTFN_SIZE`). Guest code cannot read it.
pub const HOSTFN_SIZE: u64 = 0x10_0000;

/// Bytes between synthetic slot addresses. Slot `i` is `HOSTFN_BASE + 16 * i`.
pub const HOSTFN_STRIDE: u64 = 16;

/// `hostfn.c` `MAX_HOSTFN`. `dispatch.c` holds half of its host-function cap.
pub const MAX_HOST_FNS: usize = 4096;

const _: () = {
    let last = HOSTFN_BASE.get() + HOSTFN_STRIDE * (MAX_HOST_FNS as u64 - 1);
    assert!(last < GuestAddr::RETURN_TO_HOST.get());
    assert!(GuestAddr::RETURN_TO_HOST.get() < HOSTFN_BASE.get() + HOSTFN_SIZE);
};

/// Synthetic address of one registered host function.
///
/// Aligned to [`HOSTFN_STRIDE`], at or above [`HOSTFN_BASE`], and strictly
/// below [`GuestAddr::RETURN_TO_HOST`]. Index is below [`MAX_HOST_FNS`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct HostFnAddr(GuestAddr);

impl HostFnAddr {
    pub const fn from_index(index: u32) -> Result<Self, Error> {
        if index as usize >= MAX_HOST_FNS {
            return Err(Error::TooManyHostFns);
        }
        let raw = HOSTFN_BASE.get() + HOSTFN_STRIDE * index as u64;
        if raw >= GuestAddr::RETURN_TO_HOST.get() {
            return Err(Error::WindowFull);
        }
        Ok(Self(GuestAddr::new(raw)))
    }

    pub const fn try_from_guest(addr: GuestAddr) -> Result<Self, Error> {
        let raw = addr.get();
        let base = HOSTFN_BASE.get();
        if raw < base || raw >= GuestAddr::RETURN_TO_HOST.get() || (raw - base) % HOSTFN_STRIDE != 0
        {
            return Err(Error::MalformedAddress);
        }
        let index = (raw - base) / HOSTFN_STRIDE;
        if index >= MAX_HOST_FNS as u64 {
            return Err(Error::TooManyHostFns);
        }
        Ok(Self(addr))
    }

    pub const fn get(self) -> GuestAddr {
        self.0
    }

    pub const fn index(self) -> u32 {
        ((self.0.get() - HOSTFN_BASE.get()) / HOSTFN_STRIDE) as u32
    }
}

pub(crate) fn slot_index(pc: u64) -> Option<usize> {
    let addr = HostFnAddr::try_from_guest(GuestAddr::new(pc)).ok()?;
    Some(addr.index() as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_zero_is_the_window_base() {
        let addr = HostFnAddr::from_index(0).unwrap();
        assert_eq!(addr.get(), HOSTFN_BASE);
        assert_eq!(addr.index(), 0);
    }

    #[test]
    fn last_slot_stays_below_the_return_sentinel() {
        let addr = HostFnAddr::from_index((MAX_HOST_FNS - 1) as u32).unwrap();
        assert!(addr.get().get() < GuestAddr::RETURN_TO_HOST.get());
        assert_eq!(HostFnAddr::try_from_guest(addr.get()).unwrap(), addr);
    }

    #[test]
    fn past_the_cap_is_not_a_slot() {
        assert_eq!(
            HostFnAddr::from_index(MAX_HOST_FNS as u32),
            Err(Error::TooManyHostFns)
        );
    }

    #[test]
    fn the_return_sentinel_is_not_a_host_function() {
        assert!(GuestAddr::RETURN_TO_HOST.is_return_sentinel());
        assert_eq!(
            HostFnAddr::try_from_guest(GuestAddr::RETURN_TO_HOST),
            Err(Error::MalformedAddress)
        );
    }

    #[test]
    fn a_misaligned_window_address_is_rejected() {
        let raw = GuestAddr::new(HOSTFN_BASE.get() + 1);
        assert_eq!(
            HostFnAddr::try_from_guest(raw),
            Err(Error::MalformedAddress)
        );
    }
}
