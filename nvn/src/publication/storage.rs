//! Thread-local chunked ReBAR slab ring for immutable shader data publications.
//! Every slab is 1 MiB of persistently mapped, BDA-enabled ReBAR memory.
//! Exact physical retirement is proved by `Arc::strong_count == 1` + Acquire fence
//! before any slab is recycled, and zero slabs are retained in long-lived caches.
use crate::{
    Error, PhysicalSlice,
    allocation::{Buffer, Span},
    context::Context,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    ptr::NonNull,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{
            AtomicU64,
            Ordering::{Acquire, Relaxed},
        },
    },
};

const SLAB_SIZE: usize = 1024 * 1024;
const MAX_SUBALLOC: usize = 64 * 1024;
/// Cap on idle + tracked in-flight slabs retained by the pool (at most 128 * 1 MiB = 128 MiB).
const MAX_RETAINED_SLABS: usize = {
    let budget = (crate::CommandCapacity::current().publication_charge as usize) / SLAB_SIZE;
    if budget < 128 { budget } else { 128 }
};

static NEXT_STORE_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub(crate) struct Registry(Mutex<Vec<Weak<Store>>>);

impl Registry {
    pub(super) fn register(&self, store: &Arc<Store>) {
        let mut stores = self.0.lock().unwrap_or_else(|p| p.into_inner());
        stores.retain(|entry| entry.strong_count() != 0);
        stores.push(Arc::downgrade(store));
    }

    pub(crate) fn reclaim_idle(&self, keep_ready: usize) -> (usize, u64) {
        let stores = {
            let mut index = self.0.lock().unwrap_or_else(|p| p.into_inner());
            index.retain(|entry| entry.strong_count() != 0);
            index.iter().filter_map(Weak::upgrade).collect::<Vec<_>>()
        };
        let mut slabs = 0;
        let mut bytes = 0;
        for store in stores {
            let (s, b) = store.reclaim_idle(keep_ready);
            slabs += s;
            bytes += b;
        }
        (slabs, bytes)
    }
}

#[derive(Default)]
struct Counts {
    live_bytes: AtomicU64,
    live_buffers: AtomicU64,
    allocations: AtomicU64,
    oversized: AtomicU64,
    recycled: AtomicU64,
    publications: AtomicU64,
    written: AtomicU64,
}

pub(crate) struct PhysicalCharge {
    bytes: u64,
    counts: Arc<Counts>,
}

impl Drop for PhysicalCharge {
    fn drop(&mut self) {
        self.counts.live_bytes.fetch_sub(self.bytes, Relaxed);
        self.counts.live_buffers.fetch_sub(1, Relaxed);
    }
}

#[derive(Default)]
struct Pool {
    ready: Vec<Arc<Buffer>>,
    in_flight: VecDeque<Arc<Buffer>>,
}

pub(crate) struct Store {
    id: u64,
    pool: Mutex<Pool>,
    registered: OnceLock<()>,
    counts: Arc<Counts>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            id: NEXT_STORE_ID.fetch_add(1, Relaxed),
            pool: Mutex::new(Pool::default()),
            registered: OnceLock::new(),
            counts: Arc::default(),
        }
    }
}

impl Store {
    fn alloc_buffer(ctx: &Arc<Context>, size: u64) -> Result<Arc<Buffer>, Error> {
        match Buffer::shader_data(ctx, size) {
            Err(Error::Vulkan(ash::vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)) => {
                ctx.reclaim_idle_capacity("publication-slab", true);
                Buffer::shader_data(ctx, size)
            }
            result => result,
        }
    }

    fn track_live(&self, buffer: &Arc<Buffer>, oversized: bool) {
        let size = buffer.size;
        self.counts.allocations.fetch_add(1, Relaxed);
        if oversized {
            self.counts.oversized.fetch_add(1, Relaxed);
        }
        self.counts.live_bytes.fetch_add(size, Relaxed);
        self.counts.live_buffers.fetch_add(1, Relaxed);
        let _ = buffer.publication.set(PhysicalCharge {
            bytes: size,
            counts: self.counts.clone(),
        });
    }

    fn acquire_slab(
        self: &Arc<Self>,
        ctx: &Arc<Context>,
    ) -> Result<(Arc<Buffer>, NonNull<u8>, bool), Error> {
        self.registered
            .get_or_init(|| ctx.publication_pools.register(self));
        let mut evicted = Vec::new();
        let reused = {
            let mut pool = self.pool.lock().unwrap();
            if let Some(buffer) = pool.ready.pop() {
                Some(buffer)
            } else {
                let mut taken = None;
                let mut remaining = pool.in_flight.len();
                while remaining != 0 {
                    remaining -= 1;
                    let Some(buffer) = pool.in_flight.pop_front() else {
                        break;
                    };
                    if Arc::strong_count(&buffer) == 1 {
                        // Synchronize with the Release in the final Arc::drop after
                        // GPU timeline completion retired every consumer.
                        std::sync::atomic::fence(Acquire);
                        if taken.is_none() {
                            taken = Some(buffer);
                        } else if pool.ready.len() < MAX_RETAINED_SLABS {
                            pool.ready.push(buffer);
                        } else {
                            evicted.push(buffer);
                        }
                    } else {
                        pool.in_flight.push_back(buffer);
                    }
                }
                taken
            }
        };
        drop(evicted);
        if let Some(buffer) = reused {
            self.counts.recycled.fetch_add(1, Relaxed);
            let ptr = buffer.memory.mapped()?;
            return Ok((buffer, ptr, false));
        }
        let buffer = Self::alloc_buffer(ctx, SLAB_SIZE as u64)?;
        let ptr = buffer.memory.mapped()?;
        self.track_live(&buffer, false);
        Ok((buffer, ptr, true))
    }

    fn retire_slab(&self, buffer: Arc<Buffer>) {
        let mut evicted = None;
        {
            let mut pool = self.pool.lock().unwrap();
            if Arc::strong_count(&buffer) == 1 {
                std::sync::atomic::fence(Acquire);
                if pool.ready.len() + pool.in_flight.len() < MAX_RETAINED_SLABS {
                    pool.ready.push(buffer);
                } else {
                    evicted = Some(buffer);
                }
            } else {
                pool.in_flight.push_back(buffer);
                if pool.ready.len() + pool.in_flight.len() > MAX_RETAINED_SLABS {
                    evicted = pool.ready.pop().or_else(|| pool.in_flight.pop_front());
                }
            }
        }
        drop(evicted);
    }

    fn allocate_oversized(
        self: &Arc<Self>,
        ctx: &Arc<Context>,
        len: usize,
    ) -> Result<(Arc<Buffer>, NonNull<u8>), Error> {
        let size = (len as u64).next_multiple_of(256);
        let buffer = Self::alloc_buffer(ctx, size)?;
        let ptr = buffer.memory.mapped()?;
        self.track_live(&buffer, true);
        Ok((buffer, ptr))
    }

    fn reclaim_idle(&self, keep_ready: usize) -> (usize, u64) {
        let mut dropped = Vec::new();
        {
            let mut pool = self.pool.lock().unwrap();
            let mut remaining = pool.in_flight.len();
            while remaining != 0 {
                remaining -= 1;
                let Some(buffer) = pool.in_flight.pop_front() else {
                    break;
                };
                if Arc::strong_count(&buffer) == 1 {
                    std::sync::atomic::fence(Acquire);
                    if pool.ready.len() < keep_ready {
                        pool.ready.push(buffer);
                    } else {
                        dropped.push(buffer);
                    }
                } else {
                    pool.in_flight.push_back(buffer);
                }
            }
            while pool.ready.len() > keep_ready {
                if let Some(buffer) = pool.ready.pop() {
                    dropped.push(buffer);
                }
            }
        }
        let count = dropped.len();
        let bytes = dropped.iter().map(|buffer| buffer.size).sum();
        drop(dropped);
        (count, bytes)
    }

    fn record_publications(&self, pubs: u64, bytes: u64) {
        self.counts.written.fetch_add(bytes, Relaxed);
        let prev = self.counts.publications.fetch_add(pubs, Relaxed);
        if (prev + pubs) / 1024 != prev / 1024 {
            self.report();
        }
    }

    fn report(&self) {
        if !platform::frame_trace::event_enabled("nvn_data_publication") {
            return;
        }
        let (ready, in_flight) = {
            let pool = self.pool.lock().unwrap();
            (pool.ready.len(), pool.in_flight.len())
        };
        let c = &self.counts;
        platform::frame_trace::event(
            "nvn_data_publication",
            format_args!(
                "publications={} written_bytes={} allocations={} oversized={} recycled={} physical_live_bytes={} physical_live_buffers={} ready_slabs={} in_flight_slabs={}",
                c.publications.load(Relaxed),
                c.written.load(Relaxed),
                c.allocations.load(Relaxed),
                c.oversized.load(Relaxed),
                c.recycled.load(Relaxed),
                c.live_bytes.load(Relaxed),
                c.live_buffers.load(Relaxed),
                ready,
                in_flight,
            ),
        );
    }
}

struct ActiveSlab {
    store_id: u64,
    store: Weak<Store>,
    buffer: Option<Arc<Buffer>>,
    ptr: NonNull<u8>,
    offset: usize,
    cap: usize,
    pubs: u64,
    written: u64,
}

impl Drop for ActiveSlab {
    fn drop(&mut self) {
        if let Some(store) = self.store.upgrade() {
            if self.pubs != 0 || self.written != 0 {
                store.record_publications(self.pubs, self.written);
            }
            if let Some(buffer) = self.buffer.take() {
                store.retire_slab(buffer);
            }
        }
    }
}

thread_local! {
    static TLS_SLAB: RefCell<Option<ActiveSlab>> = const { RefCell::new(None) };
}

/// Release any active thread-local slab on the calling thread (e.g. during Device shutdown).
pub(crate) fn release_thread_local() {
    let old = TLS_SLAB.with(|cell| cell.borrow_mut().take());
    drop(old);
}

/// Bump-allocate a `len`-byte slice from the calling worker's ReBAR slab (lock-free fast path)
/// and invoke `write` once with the destination WC pointer. `write` MUST initialize all `len`
/// bytes sequentially without reading from the WC pointer.
pub(super) fn publish(
    store: &Arc<Store>,
    ctx: &Arc<Context>,
    len: usize,
    write: impl FnOnce(*mut u8),
) -> Result<(PhysicalSlice, &'static str), Error> {
    publish_with_address(store, ctx, len, |_bda, dst| write(dst))
}

/// Like `publish`, also passing the allocated slice's exact GPU BDA to `write`
/// so self-referential headers (e.g. root + inline SSBO hints) live in one slice.
pub(super) fn publish_with_address(
    store: &Arc<Store>,
    ctx: &Arc<Context>,
    len: usize,
    write: impl FnOnce(u64, *mut u8),
) -> Result<(PhysicalSlice, &'static str), Error> {
    let align = 64usize
        .max(ctx.caps.limits.min_storage_buffer_offset_alignment as usize)
        .max(ctx.caps.limits.min_uniform_buffer_offset_alignment as usize)
        .next_power_of_two();
    if len > MAX_SUBALLOC || align > MAX_SUBALLOC {
        let (buffer, ptr) = store.allocate_oversized(ctx, len)?;
        let bda = buffer.address;
        write(bda, ptr.as_ptr());
        store.record_publications(1, len as u64);
        return Ok((
            PhysicalSlice::private(
                Span {
                    buffer,
                    offset: 0,
                    len: len as u64,
                },
                false,
            ),
            "oversized",
        ));
    }

    // Lock-free fast path: bump in the current thread's active 1 MiB ReBAR slab.
    let fast = TLS_SLAB.with(|cell| {
        let mut slot = cell.borrow_mut();
        let slab = slot.as_mut()?;
        if slab.store_id != store.id {
            return None;
        }
        let buffer = slab.buffer.as_ref()?;
        if !Arc::ptr_eq(&buffer.ctx, ctx) {
            return None;
        }
        let aligned = (slab.offset + align - 1) & !(align - 1);
        let end = aligned.checked_add(len)?;
        if end > slab.cap {
            return None;
        }
        slab.offset = end;
        slab.pubs += 1;
        slab.written += len as u64;
        let dst = unsafe { slab.ptr.as_ptr().add(aligned) };
        let span = Span {
            buffer: buffer.clone(),
            offset: aligned as u64,
            len: len as u64,
        };
        Some((dst, span))
    });

    if let Some((dst, span)) = fast {
        let bda = span.buffer.address + span.offset;
        write(bda, dst);
        return Ok((PhysicalSlice::private(span, false), "slab_bump"));
    }

    // Slow path: retire exhausted slab (flushing its batched counts) and acquire a new one.
    let old = TLS_SLAB.with(|cell| cell.borrow_mut().take());
    drop(old);

    let (buffer, ptr, fresh) = store.acquire_slab(ctx)?;
    let bda = buffer.address;
    let span = Span {
        buffer: buffer.clone(),
        offset: 0,
        len: len as u64,
    };
    let displaced = TLS_SLAB.with(|cell| {
        cell.borrow_mut().replace(ActiveSlab {
            store_id: store.id,
            store: Arc::downgrade(store),
            buffer: Some(buffer),
            ptr,
            offset: len,
            cap: SLAB_SIZE,
            pubs: 1,
            written: len as u64,
        })
    });
    drop(displaced);
    write(bda, ptr.as_ptr());
    Ok((
        PhysicalSlice::private(span, false),
        if fresh {
            "slab_allocated"
        } else {
            "slab_recycled"
        },
    ))
}
