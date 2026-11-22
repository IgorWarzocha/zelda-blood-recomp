use super::*;
use crate::map::SharedSpace;
use memory::{AddressSpace, GuestAddr};

/// An ordinary CPU-visible event's original pool incarnation. Observe or
/// modify under the device owner so retirement cannot interleave with the
/// atomic operation. A guarded word is not observable until publication.
#[derive(Clone)]
pub(in crate::graphics) struct EventWord {
    pool: Arc<Pool>,
    address: u64,
}

impl EventWord {
    pub fn backing_serial(&self) -> u64 {
        self.pool.serial
    }

    pub fn address(&self) -> u64 {
        self.address
    }

    pub fn physical(&self) -> Result<nvn::PhysicalSlice, BootFault> {
        self.check_live()?;
        self.pool.cpu_slice(self.address, 4)
    }

    pub fn signal_storage(
        &self,
        device: &nvn::Device,
        space: &SharedSpace,
    ) -> Result<nvn::PhysicalSlice, BootFault> {
        self.check_live()?;
        let memory = space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        if !memory.writable(GuestAddr::new(self.address), 4) {
            return Err(BootFault::Memory {
                detail: memory::Error::NotWritable {
                    addr: self.address,
                    size: 4,
                },
            });
        }
        drop(memory);
        // CPU and GPU addresses belong to the original pool, not to a guessed
        // identity mapping. A bare pool slice has no guest footprint and would
        // let the CPU keep reading stale canonical bytes after a native signal.
        let original = self.pool.cpu_slice(self.address, 4)?;
        let source = self
            .pool
            .source
            .ok_or_else(|| fault(("NVN event has no CPU storage", self.address)))?;
        let offset = self
            .address
            .checked_sub(source)
            .ok_or_else(|| fault(("NVN event outside CPU storage", self.address)))?;
        let guest = self.pool.range(offset, 4)?;
        let mapped = device.binding(guest, 4).map_err(fault)?;
        if mapped.address() != original.address() {
            return Err(fault(("NVN event mapping changed", self.address, guest)));
        }
        Ok(mapped)
    }

    pub fn check_live(&self) -> Result<(), BootFault> {
        if self.pool.is_live() {
            Ok(())
        } else {
            Err(fault(("NVN event backing retired", self.address)))
        }
    }

    pub fn read(&self, space: &SharedSpace, owner: &Resources) -> Result<Option<u32>, BootFault> {
        if owner.canonical_operand(self.address, 4) {
            self.check_live()?;
            let memory = space
                .lock()
                .map_err(|_| BootFault::Poisoned { what: "memory" })?;
            return memory
                .canonical_atomic_load_u32(GuestAddr::new(self.address))
                .map(Some)
                .map_err(|detail| BootFault::Memory { detail });
        }
        self.access(space, false, |memory, at| memory.atomic_load_u32(at))
    }

    pub fn signal(
        &self,
        space: &SharedSpace,
        add: bool,
        value: u32,
    ) -> Result<Option<()>, BootFault> {
        self.access(space, true, |memory, at| {
            if add {
                memory.atomic_add_u32(at, value).map(|_| ())
            } else {
                memory.atomic_store_u32(at, value)
            }
        })
    }

    fn access<T>(
        &self,
        space: &SharedSpace,
        write: bool,
        atomic: impl FnOnce(&mut AddressSpace, GuestAddr) -> Result<T, memory::Error>,
    ) -> Result<Option<T>, BootFault> {
        self.check_live()?;
        let mut memory = space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        let at = GuestAddr::new(self.address);
        if memory
            .cpu_guard()
            .is_some_and(|guard| guard.overlaps(self.address, 4))
        {
            let detail = if write {
                if memory.writable(at, 4) {
                    return Ok(None);
                }
                memory::Error::NotWritable {
                    addr: self.address,
                    size: 4,
                }
            } else {
                if memory.readable(at, 4) {
                    return Ok(None);
                }
                memory::Error::Unreadable {
                    addr: self.address,
                    size: 4,
                }
            };
            return Err(BootFault::Memory { detail });
        }
        atomic(&mut memory, at)
            .map(Some)
            .map_err(|detail| BootFault::Memory { detail })
    }
}

impl Resources {
    pub(in crate::graphics) fn event_word(
        &self,
        object: u64,
        offset: u64,
    ) -> Result<Option<EventWord>, BootFault> {
        let Some(pool) = self.pools.entries.get(&object) else {
            return Ok(None);
        };
        if !pool.directly_mapped
            || pool.flags & (PHYSICAL | VIRTUAL | CPU_NO_ACCESS) != 0
            || fit(offset, 4, pool.size).is_err()
        {
            return Ok(None);
        }
        let address = pool.range(offset, 4)?;
        if address % 4 != 0
            || !crate::active::with_space(|space| Ok(space.writable(GuestAddr::new(address), 4)))
                .map_err(|detail| BootFault::Memory { detail })?
        {
            return Ok(None);
        }
        Ok(Some(EventWord {
            pool: pool.clone(),
            address,
        }))
    }
}
