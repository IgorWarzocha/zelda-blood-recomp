//! The original live SDK pool map and buffer-wrapper transaction owners.
use super::*;
use platform::fast_hash::FastHashMap;
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

#[derive(Clone, Default)]
pub(super) struct Entries(Arc<RwLock<FastHashMap<u64, Arc<Pool>>>>);

impl Entries {
    fn read(&self) -> Result<RwLockReadGuard<'_, FastHashMap<u64, Arc<Pool>>>, BootFault> {
        self.0
            .read()
            .map_err(|_| fault(("NVN read owner poisoned", "pool_objects")))
    }

    fn write(&self) -> Result<RwLockWriteGuard<'_, FastHashMap<u64, Arc<Pool>>>, BootFault> {
        self.0
            .write()
            .map_err(|_| fault(("NVN read owner poisoned", "pool_objects")))
    }

    pub(super) fn get(&self, object: u64) -> Result<Option<Arc<Pool>>, BootFault> {
        Ok(self.read()?.get(&object).cloned())
    }

    pub(super) fn require(&self, object: u64) -> Result<Arc<Pool>, BootFault> {
        self.get(object)?
            .ok_or_else(|| fault(("unknown NVN memory pool", object)))
    }

    pub(super) fn contains(&self, object: u64) -> Result<bool, BootFault> {
        Ok(self.read()?.contains_key(&object))
    }

    pub(super) fn insert(&self, object: u64, pool: Arc<Pool>) -> Result<(), BootFault> {
        self.write()?.insert(object, pool);
        Ok(())
    }

    pub(super) fn remove(&self, object: u64) -> Result<Option<Arc<Pool>>, BootFault> {
        Ok(self.write()?.remove(&object))
    }
}

/// Native admission holds its metadata read lease for this short transaction.
/// Pool finalization/remapping keep the original exclusive metadata owner.
#[derive(Clone)]
pub(in crate::graphics) struct BufferObjects {
    pools: Entries,
    buffers: buffers::Shared,
}

impl BufferObjects {
    pub(in crate::graphics) fn invoke(
        &self,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<(), BootFault> {
        let x = call.cpu.x;
        let obj = x[0];
        match name {
            "nvnBufferInitialize" => {
                let b = call.read_array::<32>(x[1])?;
                let object = u64_at(&b, 8);
                // The current object map lends this exact incarnation. Its
                // guard is gone before directory edits; the metadata lease
                // prevents retirement between lookup and publication.
                let pool = self.pools.require(object)?;
                let offset = u64_at(&b, 16);
                let size = u64_at(&b, 24);
                pool.range(offset, size)?;
                let mut bytes = [0; 32];
                bytes[..4].copy_from_slice(b"BUF\0");
                bytes[8..].copy_from_slice(&b[8..]);
                call.write(obj, &bytes)?;
                let buffer = Buffer {
                    incarnation: Arc::new(()),
                    pool,
                    object,
                    offset,
                    size,
                };
                self.buffers.install(call.cpu, obj, buffer)?;
                call.cpu.x[0] = 1;
            }
            "nvnBufferFinalize" => {
                call.write(obj, &[0; 4])?;
                self.buffers.remove(call.cpu, obj)?;
            }
            "nvnBufferGetAddress"
            | "nvnBufferMap"
            | "nvnBufferGetSize"
            | "nvnBufferGetMemoryPool"
            | "nvnBufferGetMemoryOffset"
            | "nvnBufferGetDebugID" => {
                let (object, pool_serial, offset, size) =
                    self.buffers.lookup(Some(call.cpu), obj)?;
                let live = self.pools.require(object)?;
                if live.serial != pool_serial {
                    return Err(fault(("NVN buffer backing has been replaced", obj)));
                }
                call.cpu.x[0] = match name {
                    "nvnBufferGetAddress" => live.range(offset, size)?,
                    "nvnBufferGetSize" => size,
                    "nvnBufferGetMemoryPool" => object,
                    "nvnBufferGetMemoryOffset" => offset,
                    "nvnBufferGetDebugID" => obj,
                    "nvnBufferMap" => live.cpu().map_or(0, |a| a + offset),
                    _ => unreachable!(),
                };
            }
            "nvnBufferSetDebugLabel" => {}
            _ => return Err(unsupported(name, "buffer wrapper operation")),
        }
        Ok(())
    }
}

impl Resources {
    pub(in crate::graphics) fn buffer_objects(&self) -> BufferObjects {
        BufferObjects {
            pools: self.pools.entries.clone(),
            buffers: self.pools.buffers.clone(),
        }
    }
}
