//! Guest loads through the address space.
//!
//! Guest addresses equal host addresses. [`memory::AddressSpace::read`] copies
//! them without treating a failed read as a fault.

use memory::AddressSpace;

use super::load::{GuestLoad, LoadError};

impl GuestLoad for AddressSpace {
    fn load(&mut self, addr: u64, dst: &mut [u8]) -> Result<(), LoadError> {
        self.read(memory::GuestAddr::new(addr), dst)
            .map_err(|_| LoadError {
                addr,
                len: dst.len(),
            })
    }
}
