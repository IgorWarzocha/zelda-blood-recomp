use super::*;
use crate::map::SharedSpace;
use memory::GuestAddr;

/// An ordinary CPU-visible event's original pool incarnation. Observe or
/// modify under the device owner so retirement cannot interleave with the
/// atomic operation. A guarded scalar needs an exact completed producer;
/// direct CPU writes still require canonical publication.
#[derive(Clone)]
pub(in crate::graphics) struct EventWord {
    pool: Arc<Pool>,
    address: u64,
    physical_address: u64,
    mapping: nvn::PhysicalSlice,
}

impl EventWord {
    pub fn backing_serial(&self) -> u64 {
        self.pool.serial
    }

    pub fn address(&self) -> u64 {
        self.address
    }

    pub fn physical_address(&self) -> u64 {
        self.physical_address
    }

    pub fn raw_mapping(&self) -> Option<&nvn::PhysicalSlice> {
        self.mapping.has_raw_host_mapping().then_some(&self.mapping)
    }

    pub fn is_direct_coherent(&self) -> bool {
        self.pool.is_direct_coherent()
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
        // Event admission requires a CPU-backed direct pool, where the two
        // addresses agree. Lend the current logical binding, not a bare slice:
        // the latter would omit the guest write footprint.
        let mapped = device.binding(self.address, 4).map_err(fault)?;
        if mapped.address() != self.physical_address {
            return Err(fault(("NVN event mapping changed", self.address)));
        }
        Ok(mapped)
    }

    pub fn check_live(&self) -> Result<(), BootFault> {
        if self.pool.is_live() && self.mapping.mappings_current() {
            Ok(())
        } else {
            Err(fault(("NVN event backing retired", self.address)))
        }
    }

    pub fn signal(
        &self,
        space: &SharedSpace,
        add: bool,
        value: u32,
    ) -> Result<Option<()>, BootFault> {
        self.check_live()?;
        let mut memory = space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        let at = GuestAddr::new(self.address);
        if memory
            .cpu_guard()
            .is_some_and(|guard| guard.overlaps(self.address, 4))
        {
            return if memory.writable(at, 4) {
                Ok(None)
            } else {
                Err(BootFault::Memory {
                    detail: memory::Error::NotWritable {
                        addr: self.address,
                        size: 4,
                    },
                })
            };
        }
        if add {
            memory.atomic_add_u32(at, value).map(|_| ())
        } else {
            memory.atomic_store_u32(at, value)
        }
        .map(|()| {
            if self.pool.is_direct_coherent() {
                raw_words::clear_direct_shadows(
                    &(self.physical_address..self.physical_address + 4),
                );
            }
            Some(())
        })
        .map_err(|detail| BootFault::Memory { detail })
    }
}

impl Resources {
    pub(in crate::graphics) fn event_word(
        &self,
        device: &nvn::Device,
        object: u64,
        offset: u64,
    ) -> Result<Option<EventWord>, BootFault> {
        let Some(pool) = self.pools.entries.get(object)? else {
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
        let physical_address = pool.cpu_slice(address, 4)?.address();
        let mapping = device.binding(address, 4).map_err(fault)?;
        if mapping.address() != physical_address || mapping.mapping_witnesses().next().is_none() {
            return Ok(None);
        }
        pool.ensure_backed(offset, 4)?;
        Ok(Some(EventWord {
            pool,
            address,
            physical_address,
            mapping,
        }))
    }
}
