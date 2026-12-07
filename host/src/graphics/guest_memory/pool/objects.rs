//! The original live SDK pool map and buffer-wrapper transaction owners.
use super::*;
use platform::fast_hash::FastHashMap;
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

static NEXT_ENTRIES_ID: AtomicU64 = AtomicU64::new(1);

/// Immutable metadata fields of a live `Pool` needed by buffer wrapper and
/// recorder pool-range queries without cloning `Arc<Pool>` or locking `RwLock`.
#[derive(Clone, Copy)]
struct PoolMeta {
    serial: u64,
    address: u64,
    size: u64,
    flags: u32,
    cpu: Option<u64>,
}

impl PoolMeta {
    const EMPTY: Self = Self {
        serial: 0,
        address: 0,
        size: 0,
        flags: 0,
        cpu: None,
    };

    #[inline]
    fn from_pool(pool: &Pool) -> Self {
        Self {
            serial: pool.serial,
            address: pool.address,
            size: pool.size,
            flags: pool.flags,
            cpu: pool.cpu(),
        }
    }

    #[inline]
    fn range(self, offset: u64, size: u64) -> Result<u64, BootFault> {
        fit(offset, size, self.size)?;
        add(self.address, offset)
    }
}

#[derive(Clone, Copy)]
struct CachedPool {
    object: u64,
    meta: PoolMeta,
}

impl CachedPool {
    const EMPTY: Self = Self {
        object: 0,
        meta: PoolMeta::EMPTY,
    };
}

const POOL_CACHE_LEN: usize = 8;

#[derive(Clone, Copy)]
struct ThreadPoolCache {
    entries_id: u64,
    generation: u64,
    next_slot: usize,
    slots: [CachedPool; POOL_CACHE_LEN],
}

impl ThreadPoolCache {
    const EMPTY: Self = Self {
        entries_id: 0,
        generation: 0,
        next_slot: 0,
        slots: [CachedPool::EMPTY; POOL_CACHE_LEN],
    };
}

thread_local! {
    static POOL_CACHE: Cell<ThreadPoolCache> = const { Cell::new(ThreadPoolCache::EMPTY) };
}

struct EntriesInner {
    id: u64,
    /// Seqlock-style generation: even when quiescent, odd while `insert`/`remove`
    /// mutates `map`. Invalidates per-thread `POOL_CACHE` with a single Acquire load.
    generation: AtomicU64,
    map: RwLock<FastHashMap<u64, Arc<Pool>>>,
}

#[derive(Clone)]
pub(super) struct Entries(Arc<EntriesInner>);

impl Default for Entries {
    fn default() -> Self {
        Self(Arc::new(EntriesInner {
            id: NEXT_ENTRIES_ID.fetch_add(1, Ordering::Relaxed),
            generation: AtomicU64::new(2),
            map: RwLock::new(FastHashMap::default()),
        }))
    }
}

impl Entries {
    fn read(&self) -> Result<RwLockReadGuard<'_, FastHashMap<u64, Arc<Pool>>>, BootFault> {
        self.0
            .map
            .read()
            .map_err(|_| fault(("NVN read owner poisoned", "pool_objects")))
    }

    fn write(&self) -> Result<RwLockWriteGuard<'_, FastHashMap<u64, Arc<Pool>>>, BootFault> {
        self.0
            .map
            .write()
            .map_err(|_| fault(("NVN read owner poisoned", "pool_objects")))
    }

    #[inline]
    fn require_meta(&self, object: u64) -> Result<PoolMeta, BootFault> {
        let id = self.0.id;
        let generation = self.0.generation.load(Ordering::Acquire);
        if generation & 1 == 0
            && object != 0
            && let Ok(Some(meta)) = POOL_CACHE.try_with(|cell| {
                let cache = cell.get();
                if cache.entries_id == id && cache.generation == generation {
                    for slot in &cache.slots {
                        if slot.object == object {
                            return Some(slot.meta);
                        }
                    }
                }
                None
            })
        {
            return Ok(meta);
        }
        let (meta, gen_snapshot) = {
            let map = self.read()?;
            let pool = map
                .get(&object)
                .ok_or_else(|| fault(("unknown NVN memory pool", object)))?;
            let gen_snapshot = self.0.generation.load(Ordering::Acquire);
            (PoolMeta::from_pool(pool), gen_snapshot)
        };
        if gen_snapshot & 1 == 0 && object != 0 {
            let _ = POOL_CACHE.try_with(|cell| {
                let mut cache = cell.get();
                if cache.entries_id != id || cache.generation != gen_snapshot {
                    cache = ThreadPoolCache {
                        entries_id: id,
                        generation: gen_snapshot,
                        next_slot: 0,
                        slots: [CachedPool::EMPTY; POOL_CACHE_LEN],
                    };
                }
                let slot_idx = cache.next_slot & (POOL_CACHE_LEN - 1);
                cache.slots[slot_idx] = CachedPool { object, meta };
                cache.next_slot = slot_idx + 1;
                cell.set(cache);
            });
        }
        Ok(meta)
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
        let mut map = self.write()?;
        self.0.generation.fetch_add(1, Ordering::Release);
        map.insert(object, pool);
        self.0.generation.fetch_add(1, Ordering::Release);
        Ok(())
    }

    pub(super) fn remove(&self, object: u64) -> Result<Option<Arc<Pool>>, BootFault> {
        let mut map = self.write()?;
        self.0.generation.fetch_add(1, Ordering::Release);
        let removed = map.remove(&object);
        self.0.generation.fetch_add(1, Ordering::Release);
        Ok(removed)
    }
}

/// Native admission holds its metadata read lease for this short transaction.
/// Pool finalization/remapping keep the original exclusive metadata owner.
#[derive(Clone)]
pub(in crate::graphics) struct BufferObjects {
    pools: Entries,
    pending_direct_flushes: super::super::coherency::PendingDirectFlushes,
}

impl BufferObjects {
    pub(in crate::graphics) fn pool_range(
        &self,
        object: u64,
        offset: u64,
        size: u64,
    ) -> Result<u64, BootFault> {
        let p = self.pools.require_meta(object)?;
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
        let p = self.pools.require_meta(object)?;
        fit(offset, size, p.size)?;
        Ok(p.size - offset)
    }

    /// Guarded invalidates are lazy; host-coherent flushes hand the exact
    /// backing to the graphics owner without waiting for it here.
    pub(in crate::graphics) fn try_mapped_range(
        &self,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<bool, BootFault> {
        let x = call.cpu.x;
        let obj = x[0];
        let buffer = name.starts_with("nvnBuffer");
        let (pool, offset, size) = if buffer {
            let buf = Buffer::read(call, obj)?;
            let live = self.pools.require(buf.object)?;
            if live.serial != buf.pool_serial {
                return Err(fault(("NVN buffer backing has been replaced", obj)));
            }
            (live, buf.offset, buf.size)
        } else {
            let p = self.pools.require(obj)?;
            let size = p.size;
            (p, 0, size)
        };
        fit(x[1], x[2], size)?;
        if pool.cpu().is_none() || pool.native.is_none() || x[2] == 0 {
            return Ok(true);
        }
        pool.ensure_backed(offset + x[1], x[2])?;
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
            format_args!("bytes={} direct=true", x[2]),
        );
        self.pending_direct_flushes
            .push(super::super::coherency::DirectFlush::new(
                &pool, start, x[2],
            )?);
        Ok(true)
    }

    #[inline]
    pub(in crate::graphics) fn invoke_op(
        &self,
        call: &mut Call<'_>,
        op: BufferOp,
    ) -> Result<(), BootFault> {
        let x = call.cpu.x;
        let obj = x[0];
        match op {
            BufferOp::Initialize => {
                let b = call.read_array::<32>(x[1])?;
                let object = u64_at(&b, 8);
                // The current object map lends this exact incarnation. Its
                // guard is gone before directory edits; the metadata lease
                // prevents retirement between lookup and publication.
                let pool = self.pools.require_meta(object)?;
                let offset = u64_at(&b, 16);
                let size = u64_at(&b, 24);
                pool.range(offset, size)?;
                let bytes = Buffer {
                    object,
                    pool_serial: pool.serial,
                    offset,
                    size,
                }
                .encode();
                call.write(obj, &bytes)?;
                call.cpu.x[0] = 1;
            }
            BufferOp::Finalize => {
                call.write(obj, &[0; 4])?;
            }
            BufferOp::GetAddress
            | BufferOp::Map
            | BufferOp::GetSize
            | BufferOp::GetMemoryPool
            | BufferOp::GetMemoryOffset
            | BufferOp::GetDebugID => {
                let buf = Buffer::read(call, obj)?;
                let live = self.pools.require_meta(buf.object)?;
                if live.serial != buf.pool_serial {
                    return Err(fault(("NVN buffer backing has been replaced", obj)));
                }
                call.cpu.x[0] = match op {
                    BufferOp::GetAddress => live.range(buf.offset, buf.size)?,
                    BufferOp::GetSize => buf.size,
                    BufferOp::GetMemoryPool => buf.object,
                    BufferOp::GetMemoryOffset => buf.offset,
                    BufferOp::GetDebugID => obj,
                    BufferOp::Map => live.cpu.map_or(0, |a| a + buf.offset),
                    _ => unreachable!(),
                };
            }
            BufferOp::SetDebugLabel => {}
        }
        Ok(())
    }
}

impl Resources {
    pub(in crate::graphics) fn buffer_objects(&self) -> BufferObjects {
        BufferObjects {
            pools: self.pools.entries.clone(),
            pending_direct_flushes: self.pending_direct_flushes.clone(),
        }
    }
}
