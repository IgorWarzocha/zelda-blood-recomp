//! CPU alias geometry is sealed from the original native Mapping owners.
//! This product carries no source bytes, CPU authority or completion verdict.
use super::{Error, Program};
use crate::Device;
use crate::{BufferAccess, map::Mapping};
use std::sync::{Arc, Weak};

#[derive(Clone, Copy, Debug)]
pub struct CpuAccess {
    pub pool: u64,
    pub caller: u64,
    pub address: u64,
    pub size: u64,
    pub read: bool,
    pub write: bool,
}

#[derive(Default)]
pub(super) struct Projection {
    pub rows: Vec<CpuAccess>,
    pub mapping_fragments: usize,
}

impl Projection {
    pub fn new(accesses: &[BufferAccess], mappings: &[Arc<Mapping>]) -> Self {
        let mut product = Self::default();
        let mut first = 0;
        for access in accesses {
            let end = access.address + access.size;
            while mappings
                .get(first)
                .is_some_and(|map| map.end() <= access.address)
            {
                first += 1;
            }
            for map in mappings[first..].iter().take_while(|map| map.start < end) {
                let caller = access.address.max(map.start);
                let size = end.min(map.end()) - caller;
                let Some((pool, address)) = map.cpu_alias(caller, size) else {
                    continue;
                };
                product.mapping_fragments += 1;
                if let Some(previous) = product.rows.last_mut()
                    && previous.pool == pool
                    && previous.caller + previous.size == caller
                    && previous.address + previous.size == address
                    && (previous.read, previous.write) == (access.read, access.write)
                {
                    previous.size += size;
                } else {
                    product.rows.push(CpuAccess {
                        pool,
                        caller,
                        address,
                        size,
                        read: access.read,
                        write: access.write,
                    });
                }
            }
        }
        product
    }
}

impl Program {
    /// Source identity survives native linking and predicate wrappers. Physical
    /// encodings and current selections keep their independent lifetimes.
    pub fn source_lifetime_key(&self) -> (u64, Weak<dyn Send + Sync>) {
        let source = &self.0.source;
        (
            source.identity,
            Arc::downgrade(source) as Weak<dyn Send + Sync>,
        )
    }

    /// Requalify only removed Mapping owners before lending their projection.
    /// A matching device revision performs no row or page-table walk.
    pub fn cpu_accesses(&self, device: &Device) -> Result<&[CpuAccess], Error> {
        if !Arc::ptr_eq(&self.0.ctx, device.context()) {
            return Err(Error::WrongDevice);
        }
        self.0.validate(&device.maps)?;
        Ok(&self.0.source.metadata().cpu.rows)
    }

    pub fn cpu_projection_fragments(&self) -> usize {
        self.0.source.metadata().cpu.mapping_fragments
    }

    /// Structural rows for a detached reader. This grants no device or live
    /// mapping authority; ordered use must still qualify the original source.
    pub fn sealed_cpu_projection(&self) -> Option<&[CpuAccess]> {
        Some(&self.0.source.sealed_metadata()?.cpu.rows)
    }
}
