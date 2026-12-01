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
    authority: super::super::coherency::Authority,
    pending_alias_retires: super::super::PendingAliasRetires,
}

impl BufferObjects {
    pub(in crate::graphics) fn pool_range(
        &self,
        object: u64,
        offset: u64,
        size: u64,
    ) -> Result<u64, BootFault> {
        let p = self.pools.require(object)?;
        if p.flags & GPU_NO_ACCESS != 0 {
            return Err(fault(("NVN pool is not GPU accessible", object)));
        }
        p.range(offset, size)
    }

    pub(in crate::graphics) fn pool_remaining(
        &self,
        object: u64,
        offset: u64,
        size: u64,
    ) -> Result<u64, BootFault> {
        let p = self.pools.require(object)?;
        fit(offset, size, p.size)?;
        Ok(p.size - offset)
    }

    /// Fast path for `nvn{MemoryPool,Buffer}{Flush,Invalidate}MappedRange` without
    /// acquiring `owners.gpu`. Returns `Ok(false)` only when fallback to `owners.gpu`
    /// is required (non-direct-coherent flush or unguarded host invalidate).
    pub(in crate::graphics) fn try_mapped_range(
        &self,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<bool, BootFault> {
        let x = call.cpu.x;
        let obj = x[0];
        let buffer = name.starts_with("nvnBuffer");
        let (pool, offset, size) = if buffer {
            let (object, pool_serial, offset, size) = self.buffers.lookup(Some(call.cpu), obj)?;
            let live = self.pools.require(object)?;
            if live.serial != pool_serial {
                return Err(fault(("NVN buffer backing has been replaced", obj)));
            }
            (live, offset, size)
        } else {
            let p = self.pools.require(obj)?;
            let size = p.size;
            (p, 0, size)
        };
        fit(x[1], x[2], size)?;
        if pool.cpu().is_none() || pool.native.is_none() || x[2] == 0 {
            return Ok(true);
        }
        let start = pool.range(offset + x[1], x[2])?;
        if name.contains("Invalidate") {
            let lazy = crate::active::with_rest(|rest| rest.cpu_guard.is_some());
            if !lazy {
                return Ok(false);
            }
            platform::frame_trace::event(
                "nvn_mapped_invalidate",
                format_args!("address={start} bytes={} lazy=true", x[2]),
            );
            return Ok(true);
        }
        if !pool.is_direct_coherent() {
            return Ok(false);
        }
        let _flush = platform::frame_trace::Span::begin(
            "nvn_mapped_flush",
            format_args!("bytes={}", x[2]),
        );
        let end = add(start, x[2])?;
        let gaps = self.authority.direct_coherent_flush_gaps(start, end)?;
        let base = pool.cpu_slice(start, x[2])?.address();
        for gap in gaps {
            let phys_start = base + (gap.start - start);
            let phys_range = phys_start..phys_start + (gap.end - gap.start);
            super::super::raw_words::clear_direct_shadows(&phys_range);
            self.pending_alias_retires.push(phys_range);
        }
        Ok(true)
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
            authority: self.coherence.authority.clone(),
            pending_alias_retires: self.pending_alias_retires.clone(),
        }
    }
}
