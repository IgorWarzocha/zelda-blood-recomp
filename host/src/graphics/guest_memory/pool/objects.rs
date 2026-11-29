//! The original live SDK pool map and buffer-wrapper transaction owners.
use super::*;
use std::sync::{Mutex, MutexGuard, TryLockError};

#[derive(Clone, Default)]
pub(super) struct Entries(Arc<Mutex<BTreeMap<u64, Arc<Pool>>>>);

impl Entries {
    fn lock(&self) -> Result<MutexGuard<'_, BTreeMap<u64, Arc<Pool>>>, BootFault> {
        super::super::read_owner::lock(&self.0, "pool_objects")
    }

    pub(super) fn get(&self, object: u64) -> Result<Option<Arc<Pool>>, BootFault> {
        Ok(self.lock()?.get(&object).cloned())
    }

    pub(super) fn require(&self, object: u64) -> Result<Arc<Pool>, BootFault> {
        self.get(object)?
            .ok_or_else(|| fault(("unknown NVN memory pool", object)))
    }

    pub(super) fn contains(&self, object: u64) -> Result<bool, BootFault> {
        Ok(self.lock()?.contains_key(&object))
    }

    pub(super) fn insert(&self, object: u64, pool: Arc<Pool>) -> Result<(), BootFault> {
        self.lock()?.insert(object, pool);
        Ok(())
    }

    pub(super) fn remove(&self, object: u64) -> Result<Option<Arc<Pool>>, BootFault> {
        Ok(self.lock()?.remove(&object))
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
    fn with_directory<T>(
        &self,
        cpu: &mut cpu::Cpu,
        body: impl FnOnce(&mut Arc<BufferDirectory>) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        let owner = self.buffers.owner();
        let poisoned = BootFault::Poisoned {
            what: "NVN buffer directory",
        };
        match owner.try_lock() {
            Ok(mut dir) => return body(&mut dir),
            Err(TryLockError::Poisoned(_)) => return Err(poisoned),
            Err(TryLockError::WouldBlock) => {}
        }
        let workers = crate::active::with_rest(|rest| rest.workers.clone());
        workers.wait_host_once(cpu, || {
            let mut dir = owner.lock().map_err(|_| poisoned)?;
            body(&mut dir)
        })
    }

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
                self.with_directory(call.cpu, |directory| {
                    buffers::Shared::install_in(directory, obj, buffer)
                })?;
                call.cpu.x[0] = 1;
            }
            "nvnBufferFinalize" => {
                call.write(obj, &[0; 4])?;
                self.with_directory(call.cpu, |directory| {
                    buffers::Shared::remove_from(directory, obj)
                })?;
            }
            "nvnBufferGetAddress"
            | "nvnBufferMap"
            | "nvnBufferGetSize"
            | "nvnBufferGetMemoryPool"
            | "nvnBufferGetMemoryOffset"
            | "nvnBufferGetDebugID" => {
                let (object, pool_serial, offset, size) =
                    self.with_directory(call.cpu, |directory| {
                        let b = directory
                            .buffer(obj)
                            .ok_or_else(|| fault(("unknown NVN buffer", obj)))?;
                        Ok((b.object, b.pool.serial, b.offset, b.size))
                    })?;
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
