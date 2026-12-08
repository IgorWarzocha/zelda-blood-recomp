use crate::{
    Error,
    allocation::{Buffer, Span},
    context::Context,
};
use std::mem::MaybeUninit;
use std::{
    collections::VecDeque,
    ptr::NonNull,
    sync::{Arc, Mutex, OnceLock, RwLock, Weak},
};

mod pressure {
    //! Reclaim arena ownership only. No registry entry pins a device or a buffer.
    use super::{Buffer, Pages};
    use std::sync::{Arc, Mutex, Weak};

    #[derive(Default)]
    pub(crate) struct Registry(Mutex<Vec<Weak<Mutex<Pages>>>>);

    impl Registry {
        pub(super) fn register(&self, owner: &Arc<Mutex<Pages>>) {
            let mut owners = self.0.lock().unwrap_or_else(|p| p.into_inner());
            owners.retain(|owner| owner.strong_count() != 0);
            owners.push(Arc::downgrade(owner));
        }

        pub(crate) fn reclaim_idle(&self) -> (usize, u64) {
            let owners = {
                let mut index = self.0.lock().unwrap_or_else(|p| p.into_inner());
                index.retain(|owner| owner.strong_count() != 0);
                index.iter().filter_map(Weak::upgrade).collect::<Vec<_>>()
            };
            let mut retired = Vec::new();
            for owner in owners {
                if let Ok(mut pages) = owner.try_lock() {
                    pages.take_idle(&mut retired);
                }
            }
            // Buffer destruction and allocation lease release must not run under
            // a registry or arena lock. A concurrent retained witness is harmless:
            // we only discard our ownership, never claim live backing was freed.
            let count = retired.len();
            let bytes = retired.iter().map(|buffer| buffer.size).sum();
            drop(retired);
            (count, bytes)
        }
    }

    impl Pages {
        fn take_idle(&mut self, retired: &mut Vec<Arc<Buffer>>) {
            for current in &mut self.current {
                if current
                    .as_ref()
                    .is_some_and(|p| Arc::strong_count(&p.buffer) == 1)
                {
                    retired.push(current.take().unwrap().buffer);
                }
            }
            let mut bytes = 0u64;
            self.retired.retain(|buffer| {
                if Arc::strong_count(buffer) == 1 {
                    bytes += buffer.size;
                    retired.push(buffer.clone());
                    false
                } else {
                    true
                }
            });
            self.retired_bytes -= bytes;
        }
    }
}
pub(crate) use pressure::Registry;

#[derive(Clone, Copy)]
enum Lifetime {
    Transient,
    Retained,
}

impl Lifetime {
    fn page(self, bytes: u64, align: u64) -> (usize, u64) {
        const LARGE: u64 = 1024 * 1024;
        match self {
            Self::Transient => (0, bytes.max(LARGE)),
            Self::Retained => {
                // Similar sizes share a compact page so one surviving entry
                // never pins a 1 MiB slab of unrelated evicted directories.
                // Large retained tables (>= 64 KiB) get exact-size buffers so
                // their VRAM releases immediately on eviction without packing
                // two unrelated 128 KiB tables into a shared 256 KiB slab.
                let slot = bytes
                    .max(align)
                    .checked_next_power_of_two()
                    .unwrap_or(u64::MAX);
                let bucket = slot.ilog2().saturating_sub(8).min(12) as usize;
                let page = if slot <= 1024 {
                    64 * 1024
                } else if slot >= 64 * 1024 {
                    bytes
                } else {
                    slot.saturating_mul(4).min(128 * 1024)
                };
                (1 + bucket, bytes.max(page))
            }
        }
    }
}

struct Page {
    buffer: Arc<Buffer>,
    used: u64,
}

impl Page {
    fn reset(&mut self) {
        let mut epoch = self.buffer.arena.get().unwrap().epoch.write().unwrap();
        *epoch = epoch.checked_add(1).expect("upload epoch exhausted");
        self.used = 0;
    }
}

#[derive(Default)]
struct Pages {
    // Transient roots plus retained size classes (256-byte through 1MiB slots).
    // All current pages share one bounded retired-page recycler.
    current: [Option<Page>; 14],
    retired: VecDeque<Arc<Buffer>>,
    retired_bytes: u64,
    requests: u64,
    requested_bytes: u64,
    created_pages: u64,
    recycled_pages: u64,
    current_resets: u64,
    retired_evictions: u64,
}

impl Pages {
    // This bounds only the allocator's extra ownership. Retained native
    // programs keep their physical storage independently until completion.
    const RETAINED_BYTES: u64 = 64 << 20;

    fn take(&mut self, bytes: u64, exact: Option<u64>) -> Option<Page> {
        let max_size = exact.map(|size| size.saturating_mul(2));
        let index = self
            .retired
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                b.size >= bytes
                    && max_size.is_none_or(|limit| b.size <= limit)
                    && Arc::strong_count(b) == 1
            })
            .min_by_key(|(_, b)| b.size)
            .map(|(i, _)| i)?;
        let buffer = self.retired.remove(index).unwrap();
        self.retired_bytes -= buffer.size;
        let mut page = Page { buffer, used: 0 };
        // Weak upload witnesses may still exist. Publish a new epoch under
        // their read exclusion before exposing this page's storage again.
        page.reset();
        self.recycled_pages += 1;
        Some(page)
    }

    fn install(&mut self, current: usize, page: Page, idle_limit: u64) {
        let Some(previous) = self.current[current].replace(page) else {
            return;
        };
        if previous.buffer.size > idle_limit {
            return;
        }
        while self.retired_bytes + previous.buffer.size > idle_limit {
            // Prefer dropping an externally-pinned busy page (unusable for recycling)
            // over an idle reusable page (`strong_count == 1`).
            let victim = self
                .retired
                .iter()
                .position(|b| Arc::strong_count(b) > 1)
                .unwrap_or(0);
            let oldest = self.retired.remove(victim).unwrap();
            self.retired_bytes -= oldest.size;
            self.retired_evictions += 1;
            static AUDIT: OnceLock<bool> = OnceLock::new();
            if *AUDIT.get_or_init(|| {
                std::env::var_os("ZELDA_GPU_MEMORY_AUDIT").is_some_and(|v| v == "1")
            }) {
                let refs = Arc::strong_count(&oldest);
                if refs > 1 {
                    static PINNED_EVICTIONS: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(0);
                    let n = PINNED_EVICTIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    if n.is_power_of_two() {
                        eprintln!(
                            "nvn.upload_arena pinned_eviction count={n} bytes={} refs={refs} current_bucket={current} retired_evictions={}",
                            oldest.size, self.retired_evictions
                        );
                    }
                }
            }
        }
        self.retired_bytes += previous.buffer.size;
        self.retired.push_back(previous.buffer);
    }
}

pub(crate) struct Mapped {
    pointer: NonNull<u8>,
    transfer_source: bool,
    epoch: RwLock<u64>,
}

// The mapping belongs to the Buffer. A shared epoch guard excludes reuse,
// while independent reservations may initialize disjoint bytes in parallel.
// Each reservation has one producer and is unpublished until initialization.
// Immutable reads require its publication receipt; GPU writes are never read here.
unsafe impl Send for Mapped {}
unsafe impl Sync for Mapped {}

/// Identity and epoch of a recorded immutable upload; does not retain its arena.
#[derive(Clone)]
pub struct UploadWitness {
    owner: Weak<Buffer>,
    epoch: u64,
    offset: u64,
    size: u64,
    address: u64,
}

#[derive(Debug)]
pub enum UploadMiss {
    Released,
    Locked,
    Reused { captured: u64, current: u64 },
    Outside { offset: u64, size: u64 },
}

impl UploadWitness {
    pub(crate) fn transfer(span: &Span) -> Option<Self> {
        let mapped = span.buffer.arena.get()?;
        if !mapped.transfer_source {
            return None;
        }
        Some(Self {
            owner: Arc::downgrade(&span.buffer),
            epoch: *mapped.epoch.try_read().ok()?,
            offset: span.offset,
            size: span.len,
            address: span.buffer.address + span.offset,
        })
    }

    pub fn source_address(&self) -> u64 {
        self.address
    }

    pub(crate) fn generation(&self) -> u64 {
        self.epoch
    }

    pub fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), UploadMiss> {
        let owner = self.owner.upgrade().ok_or(UploadMiss::Released)?;
        let mapped = owner.arena.get().ok_or(UploadMiss::Released)?;
        let generation = mapped.epoch.try_read().map_err(|_| UploadMiss::Locked)?;
        if *generation != self.epoch {
            return Err(UploadMiss::Reused {
                captured: self.epoch,
                current: *generation,
            });
        }
        mapped
            .read(self.offset, self.size, offset, out)
            .ok_or(UploadMiss::Outside {
                offset,
                size: self.size,
            })
    }
}

impl Mapped {
    pub(crate) fn initialize_zeroed(
        span: &Span,
        write: impl FnOnce(u64, &mut [u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mapped = span.buffer.arena.get().unwrap();
        let _generation = mapped.epoch.read().unwrap();
        // A live reservation pins this page, covers a disjoint interval and
        // is not made available to a reader until this producer completes.
        let len = span.len as usize;
        let bytes = unsafe {
            let dst = mapped.pointer.as_ptr().add(span.offset as usize);
            dst.write_bytes(0, len);
            std::slice::from_raw_parts_mut(dst, len)
        };
        write(span.buffer.address + span.offset, bytes)
    }

    pub(crate) fn immutable_word(span: &Span, offset: u64) -> Option<u32> {
        let mapped = span.buffer.arena.get()?;
        let _generation = mapped.epoch.try_read().ok()?;
        let mut word = [0; 4];
        mapped.read(span.offset, span.len, offset, &mut word)?;
        Some(u32::from_le_bytes(word))
    }

    fn read(&self, base: u64, size: u64, offset: u64, out: &mut [u8]) -> Option<()> {
        if offset.checked_add(out.len() as u64)? > size {
            return None;
        }
        let offset = usize::try_from(base.checked_add(offset)?).ok()?;
        // Bounds and initialization come from the captured span. The caller
        // holds the epoch lock and a live Buffer, and proved immutability.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.pointer.as_ptr().add(offset),
                out.as_mut_ptr(),
                out.len(),
            );
        }
        Some(())
    }
}

pub(crate) struct Uploads {
    pages: Arc<Mutex<Pages>>,
    registered: OnceLock<()>,
    shader_data: bool,
    idle_limit: u64,
}
impl Default for Uploads {
    fn default() -> Self {
        Self::with_idle_limit(Pages::RETAINED_BYTES)
    }
}
impl Uploads {
    pub(crate) fn with_idle_limit(idle_limit: u64) -> Self {
        Self {
            pages: Arc::default(),
            registered: OnceLock::new(),
            shader_data: false,
            idle_limit,
        }
    }

    pub fn shader_data() -> Self {
        Self {
            shader_data: true,
            idle_limit: 64 << 20,
            ..Self::default()
        }
    }
    pub fn capture(&self, ctx: &Arc<Context>, bytes: &[u8]) -> Result<Span, Error> {
        self.fill(
            ctx,
            bytes.len(),
            |e| e,
            |out| Ok(out.write_copy_of_slice(bytes)),
        )
    }

    /// Retained immutable products use their own current page, but reuse the
    /// same retired pages only after every external slice owner has gone.
    pub(crate) fn capture_retained(&self, ctx: &Arc<Context>, bytes: &[u8]) -> Result<Span, Error> {
        let span = self.reserve_class(ctx, bytes.len(), Lifetime::Retained)?;
        Mapped::initialize(&span, bytes)?;
        Ok(span)
    }

    pub(crate) fn fill<E>(
        &self,
        ctx: &Arc<Context>,
        len: usize,
        error: impl Fn(Error) -> E,
        fill: impl for<'a> FnOnce(&'a mut [MaybeUninit<u8>]) -> Result<&'a [u8], E>,
    ) -> Result<Span, E> {
        let span = self.reserve(ctx, len).map_err(&error)?;
        let mapped = span.buffer.arena.get().unwrap();
        let _generation = mapped.transfer_source.then(|| mapped.epoch.read().unwrap());
        let dst = unsafe { mapped.pointer.as_ptr().add(span.offset as usize) };
        let initialized = fill(unsafe { std::slice::from_raw_parts_mut(dst.cast(), len) })?;
        if initialized.as_ptr() != dst || initialized.len() != len {
            return Err(error(Error::Invalid("incomplete upload capture")));
        }
        drop(_generation);
        Ok(span)
    }

    pub(crate) fn reserve(&self, ctx: &Arc<Context>, len: usize) -> Result<Span, Error> {
        self.reserve_class(ctx, len, Lifetime::Transient)
    }

    fn reserve_class(
        &self,
        ctx: &Arc<Context>,
        len: usize,
        lifetime: Lifetime,
    ) -> Result<Span, Error> {
        let n = len as u64;
        if n == 0 {
            return Err(Error::Invalid("empty native data"));
        }
        let align = if self.shader_data {
            64
        } else {
            256u64
                .max(ctx.caps.limits.min_storage_buffer_offset_alignment)
                .max(ctx.caps.limits.min_uniform_buffer_offset_alignment)
        };
        let (current, page_size) = lifetime.page(n, align);
        let exact = matches!(lifetime, Lifetime::Retained).then_some(page_size);
        let mut slot = self
            .pages
            .lock()
            .map_err(|_| Error::Invalid("native upload allocator poisoned"))?;
        slot.requests += 1;
        slot.requested_bytes += n;
        let mut pressure_reclaimed = false;
        let mut oom_reclaimed = false;
        let offset = loop {
            if let Some(p) = slot.current[current].as_mut()
                && Arc::strong_count(&p.buffer) == 1
            {
                p.reset();
                slot.current_resets += 1;
            }
            let offset = slot.current[current]
                .as_ref()
                .and_then(|p| p.used.checked_next_multiple_of(align))
                .unwrap_or(0);
            if slot.current[current].as_ref().is_some_and(|p| {
                exact.is_none_or(|size| p.buffer.size == size)
                    && offset <= p.buffer.size
                    && n <= p.buffer.size - offset
            }) {
                break offset;
            }
            if let Some(page) = slot.take(exact.unwrap_or(n), exact) {
                slot.install(current, page, self.idle_limit);
                break 0;
            }
            let size = page_size;
            if !pressure_reclaimed && !oom_reclaimed {
                let (local, host) = ctx.renderer.runtime_memory_headroom();
                let pressured = local.is_some_and(|[used, budget]| {
                    budget.saturating_sub(used).saturating_sub(size) <= budget / 5
                }) || host
                    .is_some_and(|available| available <= size.saturating_add(self.idle_limit));
                if pressured {
                    // No allocator lock spans cross-owner destruction. Recheck
                    // the original size class in case another producer filled it.
                    drop(slot);
                    ctx.reclaim_idle_capacity("upload-growth", false);
                    slot = self
                        .pages
                        .lock()
                        .map_err(|_| Error::Invalid("native upload allocator poisoned"))?;
                    pressure_reclaimed = true;
                    continue;
                }
            }
            let result = if self.shader_data {
                Buffer::shader_data(ctx, size)
            } else {
                Buffer::new(ctx, size, true)
            };
            let buffer = match result {
                Err(Error::Vulkan(ash::vk::Result::ERROR_OUT_OF_DEVICE_MEMORY))
                    if !oom_reclaimed =>
                {
                    drop(slot);
                    ctx.reclaim_idle_capacity("upload-allocation", true);
                    slot = self
                        .pages
                        .lock()
                        .map_err(|_| Error::Invalid("native upload allocator poisoned"))?;
                    oom_reclaimed = true;
                    continue;
                }
                result => result?,
            };
            let dest = buffer.memory.mapped()?;
            assert!(
                buffer
                    .arena
                    .set(Mapped {
                        pointer: dest,
                        transfer_source: !self.shader_data,
                        epoch: RwLock::new(0),
                    })
                    .is_ok()
            );
            self.registered
                .get_or_init(|| ctx.upload_arenas.register(&self.pages));
            slot.created_pages += 1;
            slot.install(current, Page { buffer, used: 0 }, self.idle_limit);
            break 0;
        };
        let p = slot.current[current].as_mut().unwrap();
        p.used = offset + n;
        let span = Span {
            buffer: p.buffer.clone(),
            offset,
            len: n,
        };
        if slot.requests.is_multiple_of(256)
            && platform::frame_trace::event_enabled("nvn_upload_arena")
        {
            let current_bytes: u64 = slot.current.iter().flatten().map(|p| p.buffer.size).sum();
            let current_used: u64 = slot.current.iter().flatten().map(|p| p.used).sum();
            platform::frame_trace::event(
                "nvn_upload_arena",
                format_args!(
                    "owner={} shader_data={} requests={} requested_bytes={} created_pages={} recycled_pages={} current_resets={} retired_evictions={} current_bytes={current_bytes} current_used={current_used} retired_bytes={} retired_pages={} retired_limit={}",
                    self as *const Self as usize,
                    self.shader_data,
                    slot.requests,
                    slot.requested_bytes,
                    slot.created_pages,
                    slot.recycled_pages,
                    slot.current_resets,
                    slot.retired_evictions,
                    slot.retired_bytes,
                    slot.retired.len(),
                    self.idle_limit,
                ),
            );
        }
        Ok(span)
    }
}

impl Mapped {
    pub(crate) fn initialize(span: &Span, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() as u64 != span.len {
            return Err(Error::Invalid("wrong retained shader data length"));
        }
        let mapped = span.buffer.arena.get().unwrap();
        let _generation = mapped.epoch.read().unwrap();
        // The reservation pins the page and has one producer.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                mapped.pointer.as_ptr().add(span.offset as usize),
                bytes.len(),
            )
        }
        Ok(())
    }
}
