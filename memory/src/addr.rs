use crate::host;

/// Guest virtual address.
///
/// Guest addresses currently equal host addresses.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestAddr(u64);

impl GuestAddr {
    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    /// Host pointer for this address.
    ///
    /// The current runtime uses identity mapping: the guest address is the
    /// host address.
    pub const fn as_host_ptr(self) -> *mut u8 {
        self.0 as usize as *mut u8
    }

    /// `LD8` from `runtime/cpu.h`. The address is the host address.
    ///
    /// # Safety
    ///
    /// `self` must be mapped readable for one byte, as a generated load requires.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn load_u8(self) -> u8 {
        unsafe { host::load_u8(self.0) }
    }

    /// `LD16`. Unaligned, matching the packed guest load.
    ///
    /// # Safety
    ///
    /// `self` must be mapped readable for two bytes.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn load_u16(self) -> u16 {
        unsafe { host::load_u16(self.0) }
    }

    /// `LD32`. Unaligned, matching the packed guest load.
    ///
    /// # Safety
    ///
    /// `self` must be mapped readable for four bytes.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn load_u32(self) -> u32 {
        unsafe { host::load_u32(self.0) }
    }

    /// `LD64`. Unaligned, matching the packed guest load.
    ///
    /// # Safety
    ///
    /// `self` must be mapped readable for eight bytes.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn load_u64(self) -> u64 {
        unsafe { host::load_u64(self.0) }
    }

    /// `ST8`. The address is the host address.
    ///
    /// # Safety
    ///
    /// `self` must be mapped writable for one byte, as a generated store requires.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn store_u8(self, value: u8) {
        unsafe {
            host::store_u8(self.0, value);
        }
    }

    /// `ST16`. Unaligned, matching the packed guest store.
    ///
    /// # Safety
    ///
    /// `self` must be mapped writable for two bytes.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn store_u16(self, value: u16) {
        unsafe {
            host::store_u16(self.0, value);
        }
    }

    /// `ST32`. Unaligned, matching the packed guest store.
    ///
    /// # Safety
    ///
    /// `self` must be mapped writable for four bytes.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn store_u32(self, value: u32) {
        unsafe {
            host::store_u32(self.0, value);
        }
    }

    /// `ST64`. Unaligned, matching the packed guest store.
    ///
    /// # Safety
    ///
    /// `self` must be mapped writable for eight bytes.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn store_u64(self, value: u64) {
        unsafe {
            host::store_u64(self.0, value);
        }
    }
}
