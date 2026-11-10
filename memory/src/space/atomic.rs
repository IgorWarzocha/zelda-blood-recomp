use crate::{Error, GuestAddr};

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
