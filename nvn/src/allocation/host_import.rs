//! Unified 8 MiB chunked zero-copy guest pool imports via `/dev/udmabuf` + `VK_EXT_external_memory_dma_buf`.
//!
//! Exports 8 MiB chunks of `F_SEAL_SHRINK`-sealed `Shared` (`memfd`) slices as Linux `dma_buf`
//! fds and imports them directly via `VkImportMemoryFdInfoKHR` (`DMA_BUF_BIT_EXT`).
//! - Single-chunk pools bind directly to their shared 8 MiB chunk BO (no minimum size floor).
//! - Multi-chunk pools use a `VK_BUFFER_CREATE_SPARSE_BINDING_BIT` buffer and bind only
//!   non-hole chunks on init and on demand (`lseek(SEEK_DATA)` + explicit GPU/SDK range bounds),
//!   avoiding eager pinning of sparse multi-GiB virtual holes and eliminating ReBAR fallback spill.
use super::{Buffer, GuestOrigin, Memory, Pool};
use crate::{Device, Error, context::Context};
use ash::vk;
use native_vk::graphics::HostImportedMemory;
use platform::fast_hash::FastHashMap;
use std::{
    any::Any,
    ptr::NonNull,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};

/// Unified chunk size (8 MiB): multiple of 64 KiB RADV sparse alignment and 4 KiB page size.
pub const CHUNK_SIZE: u64 = 8 << 20;
const SPARSE_ALIGN: u64 = 64 << 10;
const SMALL_STRADDLER_EAGER_BYTES: u64 = 2 * CHUNK_SIZE;
const SOFT_BO_WARN_THRESHOLD: usize = 1024;
const SEEK_DATA: std::os::raw::c_int = 3;

unsafe extern "C" {
    fn lseek(fd: std::os::raw::c_int, offset: i64, whence: std::os::raw::c_int) -> i64;
}

fn disabled_by_env() -> bool {
    static DISABLED: OnceLock<bool> = OnceLock::new();
    *DISABLED.get_or_init(|| std::env::var_os("ZELDA_DISABLE_HOST_IMPORT").is_some())
}

static LIVE_BOS: AtomicUsize = AtomicUsize::new(0);
static PEAK_BOS: AtomicUsize = AtomicUsize::new(0);
static SOFT_WARNED: AtomicBool = AtomicBool::new(false);
static DECLINE_WARNED: AtomicBool = AtomicBool::new(false);
static HOST_IMPORT_FLAGS: OnceLock<vk::MemoryPropertyFlags> = OnceLock::new();
static CHUNK_REGISTRY: OnceLock<Mutex<FastHashMap<(usize, i32, u64), Weak<HostImportChunk>>>> =
    OnceLock::new();
static SEEK_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static SPARSE_UNBACKED_COUNT: AtomicUsize = AtomicUsize::new(0);
static SPARSE_POOLS: OnceLock<Mutex<Vec<Weak<SparseHostPool>>>> = OnceLock::new();

pub(crate) fn has_live_slabs() -> bool {
    LIVE_BOS.load(Ordering::Relaxed) != 0 || SPARSE_UNBACKED_COUNT.load(Ordering::Acquire) != 0
}

pub(crate) fn has_unbacked_sparse_pools() -> bool {
    SPARSE_UNBACKED_COUNT.load(Ordering::Acquire) != 0
}

struct LiveExportLease {
    slot: Option<(Arc<[AtomicUsize]>, usize)>,
}

impl LiveExportLease {
    fn acquire(live_exports: &Arc<[AtomicUsize]>, chunk_idx: u64) -> Self {
        let idx = chunk_idx as usize;
        if let Some(counter) = live_exports.get(idx) {
            counter.fetch_add(1, Ordering::SeqCst);
            Self {
                slot: Some((live_exports.clone(), idx)),
            }
        } else {
            Self { slot: None }
        }
    }
}

impl Drop for LiveExportLease {
    fn drop(&mut self) {
        if let Some((live_exports, idx)) = &self.slot
            && let Some(counter) = live_exports.get(*idx)
        {
            counter.fetch_sub(1, Ordering::Release);
        }
    }
}

/// Field drop order is significant: `memory` (`vkFreeMemory` + fd close) drops
/// before `_live_export` decrements `chunk_live_exports[chunk_idx]`.
pub(super) struct HostImportChunk {
    memory: HostImportedMemory,
    file_offset: u64,
    size: u64,
    discard_epoch: u64,
    _live_export: LiveExportLease,
}

impl HostImportChunk {
    pub(super) fn flags(&self) -> vk::MemoryPropertyFlags {
        self.memory.flags
    }

    pub(super) fn memory(&self) -> &HostImportedMemory {
        &self.memory
    }
}

impl Drop for HostImportChunk {
    fn drop(&mut self) {
        LIVE_BOS.fetch_sub(1, Ordering::Relaxed);
    }
}

fn chunk_registry() -> &'static Mutex<FastHashMap<(usize, i32, u64), Weak<HostImportChunk>>> {
    CHUNK_REGISTRY.get_or_init(|| Mutex::new(FastHashMap::default()))
}

fn sparse_pools_registry() -> &'static Mutex<Vec<Weak<SparseHostPool>>> {
    SPARSE_POOLS.get_or_init(|| Mutex::new(Vec::new()))
}

fn default_host_import_flags(ctx: &Context) -> vk::MemoryPropertyFlags {
    if let Some(&flags) = HOST_IMPORT_FLAGS.get() {
        return flags;
    }
    let coherent = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
    let cached = coherent | vk::MemoryPropertyFlags::HOST_CACHED;
    for i in 0..ctx.heaps.memory_type_count {
        let flags = ctx.heaps.memory_types[i as usize].property_flags;
        if flags.contains(cached) && !flags.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL) {
            return flags;
        }
    }
    cached
}

fn raw_pool_usage() -> vk::BufferUsageFlags {
    vk::BufferUsageFlags::TRANSFER_SRC
        | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
        | vk::BufferUsageFlags::UNIFORM_BUFFER
        | vk::BufferUsageFlags::UNIFORM_TEXEL_BUFFER
        | vk::BufferUsageFlags::STORAGE_TEXEL_BUFFER
        | vk::BufferUsageFlags::TRANSFER_DST
        | vk::BufferUsageFlags::STORAGE_BUFFER
        | vk::BufferUsageFlags::INDIRECT_BUFFER
        | vk::BufferUsageFlags::VERTEX_BUFFER
        | vk::BufferUsageFlags::INDEX_BUFFER
}

fn range_first_data(memfd: i32, lo: u64, hi: u64) -> Option<u64> {
    if lo >= hi {
        return None;
    }
    let _guard = SEEK_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let off = unsafe { lseek(memfd, lo as i64, SEEK_DATA) };
    (off >= 0 && (off as u64) < hi).then_some(off as u64)
}

fn chunk_epoch(epochs: &[AtomicU64], chunk_idx: u64) -> u64 {
    epochs
        .get(chunk_idx as usize)
        .map_or(0, |a| a.load(Ordering::Acquire))
}

fn wait_even_chunk_epoch(epochs: &[AtomicU64], chunk_idx: u64) -> u64 {
    let Some(slot) = epochs.get(chunk_idx as usize) else {
        return 0;
    };
    loop {
        let epoch = slot.load(Ordering::SeqCst);
        if epoch & 1 == 0 {
            return epoch;
        }
        std::hint::spin_loop();
    }
}

fn find_live_chunk(
    device_id: usize,
    memfd: i32,
    chunk_idx: u64,
    epochs: &[AtomicU64],
) -> Option<Arc<HostImportChunk>> {
    let expected = chunk_epoch(epochs, chunk_idx);
    let guard = chunk_registry().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .get(&(device_id, memfd, chunk_idx))
        .and_then(Weak::upgrade)
        .filter(|chunk| chunk.discard_epoch == expected)
}

#[allow(clippy::too_many_arguments)]
fn acquire_chunk(
    ctx: &Arc<Context>,
    usage: vk::BufferUsageFlags,
    canonical_base: NonNull<u8>,
    memfd: i32,
    memfd_len: u64,
    chunk_idx: u64,
    epochs: &[AtomicU64],
    live_exports: &Arc<[AtomicUsize]>,
    slab_owner: &Arc<dyn Any + Send + Sync>,
) -> Result<Option<Arc<HostImportChunk>>, Error> {
    let device_id = Arc::as_ptr(ctx) as usize;
    let key = (device_id, memfd, chunk_idx);
    let chunk_start = chunk_idx
        .checked_mul(CHUNK_SIZE)
        .ok_or(Error::Invalid("host import chunk overflow"))?;
    let chunk_end = chunk_start.saturating_add(CHUNK_SIZE).min(memfd_len);
    let chunk_size = chunk_end.saturating_sub(chunk_start);
    if chunk_size == 0 {
        return Ok(None);
    }
    let ptr_addr = (canonical_base.as_ptr() as usize)
        .checked_add(chunk_start as usize)
        .ok_or(Error::Invalid("host import canonical pointer overflow"))?;
    let chunk_ptr =
        NonNull::new(ptr_addr as *mut u8).ok_or(Error::Invalid("host import null pointer"))?;

    for _attempt in 0..2 {
        let live_lease = LiveExportLease::acquire(live_exports, chunk_idx);
        let expected = wait_even_chunk_epoch(epochs, chunk_idx);
        let mut guard = chunk_registry().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(chunk) = guard
            .get(&key)
            .and_then(Weak::upgrade)
            .filter(|chunk| chunk.discard_epoch == expected)
        {
            return Ok(Some(chunk));
        }
        let memory = match unsafe {
            ctx.renderer.import_host_memory(
                memfd,
                chunk_start,
                chunk_ptr,
                chunk_size,
                usage,
                slab_owner.clone(),
            )
        } {
            Ok(memory) => memory,
            Err(result) => {
                if !DECLINE_WARNED.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "nvn.host_import: import_host_memory declined ({result:?}) chunk={chunk_idx} bo_bytes={chunk_size} file_offset={chunk_start:#x}; falling back"
                    );
                }
                return Ok(None);
            }
        };
        if chunk_epoch(epochs, chunk_idx) != expected {
            drop(memory);
            drop(guard);
            drop(live_lease);
            continue;
        }
        let memory_type = memory.memory_type;
        let _ = HOST_IMPORT_FLAGS.get_or_init(|| memory.flags);
        let chunk = Arc::new(HostImportChunk {
            memory,
            file_offset: chunk_start,
            size: chunk_size,
            discard_epoch: expected,
            _live_export: live_lease,
        });
        if guard.len() > 256 {
            guard.retain(|_, weak| weak.strong_count() != 0);
        }
        guard.insert(key, Arc::downgrade(&chunk));
        let live = LIVE_BOS.fetch_add(1, Ordering::Relaxed) + 1;
        let prev_peak = PEAK_BOS.fetch_max(live, Ordering::Relaxed);
        if live > SOFT_BO_WARN_THRESHOLD && !SOFT_WARNED.swap(true, Ordering::Relaxed) {
            eprintln!(
                "nvn.host_import: WARNING live DMA-BUF chunks reached {live} (> soft threshold {SOFT_BO_WARN_THRESHOLD})"
            );
        }
        if live <= 4 || (live > prev_peak && live % 16 == 0) {
            eprintln!(
                "nvn.host_import: placement=dmabuf-chunk chunk_bytes={chunk_size} file_offset={chunk_start:#x} memory_type={memory_type} live_dmabuf_bos={live}"
            );
        }
        return Ok(Some(chunk));
    }
    Ok(None)
}

struct SparseState {
    backed: Vec<Arc<HostImportChunk>>,
    unbacked_chunks: Vec<u64>,
}

/// Sparse `VK_BUFFER_CREATE_SPARSE_BINDING_BIT` host-imported buffer backed on demand
/// per 8 MiB `HostImportChunk`.
///
/// Field drop order is significant: `Drop::drop` destroys `buffer` and `bind_fence` first,
/// then `state` drops `backed` chunks (`vkFreeMemory`), then `slab_owner` (`Arc<Shared>`),
/// then `_pool_pin` unpins `memfd` ranges last.
pub(crate) struct SparseHostPool {
    ctx: Arc<Context>,
    buffer: vk::Buffer,
    bind_fence: vk::Fence,
    flags: vk::MemoryPropertyFlags,
    device_id: usize,
    memfd: i32,
    memfd_len: u64,
    canonical_base: usize,
    aligned_start: u64,
    aligned_end: u64,
    chunk_epochs: Arc<[AtomicU64]>,
    chunk_live_exports: Arc<[AtomicUsize]>,
    usage: vk::BufferUsageFlags,
    live: AtomicBool,
    has_unbacked: AtomicBool,
    state: Mutex<SparseState>,
    slab_owner: Arc<dyn Any + Send + Sync>,
    _pool_pin: Arc<dyn Any + Send + Sync>,
}

// `canonical_base` is a process-wide immutable canonical `Shared` base address kept alive
// by `slab_owner` until `SparseHostPool::drop`.
unsafe impl Send for SparseHostPool {}
unsafe impl Sync for SparseHostPool {}

impl Drop for SparseHostPool {
    fn drop(&mut self) {
        self.mark_retired();
        unsafe {
            self.ctx.vk.destroy_buffer(self.buffer, None);
            self.ctx.vk.destroy_fence(self.bind_fence, None);
        }
    }
}

impl SparseHostPool {
    pub(crate) fn flags(&self) -> vk::MemoryPropertyFlags {
        self.flags
    }

    pub(crate) fn mark_retired(&self) {
        self.live.store(false, Ordering::Release);
        if self.has_unbacked.swap(false, Ordering::AcqRel) {
            SPARSE_UNBACKED_COUNT.fetch_sub(1, Ordering::AcqRel);
        }
    }

    fn bind_chunk_list(
        ctx: &Context,
        buffer: vk::Buffer,
        bind_fence: vk::Fence,
        aligned_start: u64,
        aligned_end: u64,
        chunks: &[(u64, Arc<HostImportChunk>)],
    ) -> Result<(), Error> {
        if chunks.is_empty() {
            return Ok(());
        }
        let mut binds = Vec::with_capacity(chunks.len());
        for &(_, ref chunk) in chunks {
            let chunk_start = chunk.file_offset;
            let chunk_end = chunk_start + chunk.size;
            let seg_lo = chunk_start.max(aligned_start);
            let seg_hi = chunk_end.min(aligned_end);
            if seg_lo >= seg_hi {
                continue;
            }
            binds.push(
                vk::SparseMemoryBind::default()
                    .resource_offset(seg_lo - aligned_start)
                    .size(seg_hi - seg_lo)
                    .memory(chunk.memory().memory)
                    .memory_offset(seg_lo - chunk_start),
            );
        }
        if binds.is_empty() {
            return Ok(());
        }
        let buf_bind = [vk::SparseBufferMemoryBindInfo::default()
            .buffer(buffer)
            .binds(&binds)];
        let info = [vk::BindSparseInfo::default().buffer_binds(&buf_bind)];
        unsafe {
            ctx.vk.reset_fences(&[bind_fence])?;
            ctx.renderer.bind_sparse(&info, bind_fence)?;
            ctx.vk.wait_for_fences(&[bind_fence], true, u64::MAX)?;
        }
        Ok(())
    }

    /// Ensure `[span_offset, span_offset + len)` (relative to `aligned_start`) is physically
    /// backed by 8 MiB DMA-BUF chunks bound via `vkQueueBindSparse`.
    pub(crate) fn ensure_backed(&self, span_offset: u64, len: u64) -> Result<(), Error> {
        if len == 0
            || !self.has_unbacked.load(Ordering::Acquire)
            || !self.live.load(Ordering::Acquire)
        {
            return Ok(());
        }
        let Some(range_start) = self.aligned_start.checked_add(span_offset) else {
            return Err(Error::Address(span_offset));
        };
        let range_end = range_start.saturating_add(len).min(self.aligned_end);
        let range_start = range_start.max(self.aligned_start);
        if range_start >= range_end {
            return Ok(());
        }
        let first_c = range_start / CHUNK_SIZE;
        let last_c = (range_end - 1) / CHUNK_SIZE;

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !self.live.load(Ordering::Acquire) || state.unbacked_chunks.is_empty() {
            return Ok(());
        }
        let lo_idx = state.unbacked_chunks.partition_point(|&c| c < first_c);
        let hi_idx = state.unbacked_chunks.partition_point(|&c| c <= last_c);
        if lo_idx >= hi_idx {
            return Ok(());
        }

        let canonical_base = NonNull::new(self.canonical_base as *mut u8)
            .ok_or(Error::Invalid("sparse pool null canonical base"))?;
        let mut to_bind = Vec::with_capacity(hi_idx - lo_idx);
        let mut acquired_chunks = Vec::with_capacity(hi_idx - lo_idx);
        for &c in &state.unbacked_chunks[lo_idx..hi_idx] {
            let chunk = acquire_chunk(
                &self.ctx,
                self.usage,
                canonical_base,
                self.memfd,
                self.memfd_len,
                c,
                &self.chunk_epochs,
                &self.chunk_live_exports,
                &self.slab_owner,
            )?
            .ok_or_else(|| Error::Resource(format!("sparse chunk {c} import declined")))?;
            acquired_chunks.push((c, chunk));
        }
        Self::bind_chunk_list(
            &self.ctx,
            self.buffer,
            self.bind_fence,
            self.aligned_start,
            self.aligned_end,
            &acquired_chunks,
        )?;
        for (c, chunk) in acquired_chunks {
            state.backed.push(chunk);
            to_bind.push(c);
        }
        state.unbacked_chunks.drain(lo_idx..hi_idx);
        if state.unbacked_chunks.is_empty() && self.has_unbacked.swap(false, Ordering::AcqRel) {
            SPARSE_UNBACKED_COUNT.fetch_sub(1, Ordering::AcqRel);
        }
        let _ = to_bind;
        Ok(())
    }

    /// Scan `unbacked_chunks` with `lseek(SEEK_DATA)` so any guest CPU-faulted pages
    /// since pool creation are bound via `vkQueueBindSparse` before GPU submission.
    fn sync_dirty_chunks(&self) -> Result<(), Error> {
        if !self.has_unbacked.load(Ordering::Acquire) || !self.live.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !self.live.load(Ordering::Acquire) || state.unbacked_chunks.is_empty() {
            return Ok(());
        }
        let mut dirty_chunks = Vec::new();
        let mut i = 0;
        let len = state.unbacked_chunks.len();
        while i < len {
            let start_c = state.unbacked_chunks[i];
            let mut end_c = start_c;
            i += 1;
            while i < len && state.unbacked_chunks[i] == end_c + 1 {
                end_c = state.unbacked_chunks[i];
                i += 1;
            }
            let run_lo = (start_c * CHUNK_SIZE).max(self.aligned_start);
            let run_hi = ((end_c + 1) * CHUNK_SIZE)
                .min(self.memfd_len)
                .min(self.aligned_end);
            let mut cursor = run_lo;
            while cursor < run_hi {
                let Some(data_off) = range_first_data(self.memfd, cursor, run_hi) else {
                    break;
                };
                let c = data_off / CHUNK_SIZE;
                dirty_chunks.push(c);
                cursor = ((c + 1) * CHUNK_SIZE).min(run_hi);
            }
        }
        if dirty_chunks.is_empty() {
            return Ok(());
        }
        let canonical_base = NonNull::new(self.canonical_base as *mut u8)
            .ok_or(Error::Invalid("sparse pool null canonical base"))?;
        let mut acquired = Vec::with_capacity(dirty_chunks.len());
        for &c in &dirty_chunks {
            let chunk = acquire_chunk(
                &self.ctx,
                self.usage,
                canonical_base,
                self.memfd,
                self.memfd_len,
                c,
                &self.chunk_epochs,
                &self.chunk_live_exports,
                &self.slab_owner,
            )?
            .ok_or_else(|| Error::Resource(format!("sparse chunk {c} import declined")))?;
            acquired.push((c, chunk));
        }
        Self::bind_chunk_list(
            &self.ctx,
            self.buffer,
            self.bind_fence,
            self.aligned_start,
            self.aligned_end,
            &acquired,
        )?;
        for (_, chunk) in acquired {
            state.backed.push(chunk);
        }
        let mut dirty_iter = dirty_chunks.into_iter().peekable();
        state.unbacked_chunks.retain(|&c| {
            while let Some(&d) = dirty_iter.peek()
                && d < c
            {
                dirty_iter.next();
            }
            if dirty_iter.peek() == Some(&c) {
                dirty_iter.next();
                false
            } else {
                true
            }
        });
        if state.unbacked_chunks.is_empty() && self.has_unbacked.swap(false, Ordering::AcqRel) {
            SPARSE_UNBACKED_COUNT.fetch_sub(1, Ordering::AcqRel);
        }
        Ok(())
    }
}

pub(crate) fn ensure_buffer_backed(
    buffer: &Buffer,
    span_offset: u64,
    len: u64,
) -> Result<(), Error> {
    if let Some(sparse) = buffer.memory.sparse_host_pool() {
        sparse.ensure_backed(span_offset, len)?;
    }
    Ok(())
}

/// Bind any CPU-written (`SEEK_DATA`) unbacked chunks on live sparse host pools belonging to `ctx`.
pub(crate) fn sync_sparse_pools(ctx: &Arc<Context>) -> Result<(), Error> {
    if !has_unbacked_sparse_pools() {
        return Ok(());
    }
    let device_id = Arc::as_ptr(ctx) as usize;
    let live: Vec<Arc<SparseHostPool>> = {
        let mut guard = sparse_pools_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        guard.retain(|weak| {
            let Some(pool) = weak.upgrade() else {
                return false;
            };
            if !pool.has_unbacked.load(Ordering::Acquire) || !pool.live.load(Ordering::Acquire) {
                return false;
            }
            if pool.device_id == device_id {
                out.push(pool);
            }
            true
        });
        out
    };
    for pool in live {
        pool.sync_dirty_chunks()?;
    }
    Ok(())
}

impl Buffer {
    #[track_caller]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn host_imported(
        ctx: &Arc<Context>,
        canonical_base: NonNull<u8>,
        canonical_ptr: NonNull<u8>,
        memfd_len: u64,
        size: u64,
        memfd: i32,
        file_offset: u64,
        chunk_epochs: Arc<[AtomicU64]>,
        chunk_live_exports: Arc<[AtomicUsize]>,
        slab_owner: Arc<dyn Any + Send + Sync>,
        pool_pin: Arc<dyn Any + Send + Sync>,
    ) -> Result<Option<Arc<Self>>, Error> {
        if disabled_by_env() {
            return Ok(None);
        }
        if size == 0 {
            return Err(Error::Invalid("empty allocation"));
        }
        debug_assert_eq!(chunk_epochs.len(), memfd_len.div_ceil(CHUNK_SIZE) as usize);
        debug_assert_eq!(chunk_live_exports.len(), chunk_epochs.len());
        let usage = raw_pool_usage();
        let end_offset = file_offset
            .checked_add(size)
            .ok_or(Error::Invalid("host import pool offset overflow"))?;
        if end_offset > memfd_len {
            return Err(Error::Invalid("host import pool exceeds memfd"));
        }
        let first_chunk = file_offset / CHUNK_SIZE;
        let last_chunk = (end_offset - 1) / CHUNK_SIZE;

        if first_chunk == last_chunk {
            let Some(chunk) = acquire_chunk(
                ctx,
                usage,
                canonical_base,
                memfd,
                memfd_len,
                first_chunk,
                &chunk_epochs,
                &chunk_live_exports,
                &slab_owner,
            )?
            else {
                return Ok(None);
            };
            let memory_offset = file_offset - chunk.file_offset;
            let handle = match ctx.renderer.bind_host_buffer(
                chunk.memory(),
                memory_offset,
                size,
                usage,
            ) {
                Ok(handle) => handle,
                Err(result) => {
                    if !DECLINE_WARNED.swap(true, Ordering::Relaxed) {
                        eprintln!(
                            "nvn.host_import: bind_host_buffer declined ({result:?}) offset={memory_offset} bytes={size}; falling back"
                        );
                    }
                    return Ok(None);
                }
            };
            let address = unsafe {
                ctx.vk.get_buffer_device_address(
                    &vk::BufferDeviceAddressInfo::default().buffer(handle),
                )
            };
            if address == 0 || address & 0xFFF != 0 {
                unsafe { ctx.vk.destroy_buffer(handle, None) };
                return Ok(None);
            }
            let memory = Memory::host_imported(ctx, chunk, pool_pin, canonical_ptr, size);
            let buffer = Arc::new(Self {
                plans: Default::default(),
                guest_origin: Default::default(),
                ctx: ctx.clone(),
                handle,
                memory,
                size,
                pool_size: size,
                address,
                base_offset: 0,
                conditional: false,
                host: true,
                raw_host: Some(canonical_ptr.as_ptr() as usize),
                arena: Default::default(),
                publication: Default::default(),
            });
            buffer
                .guest_origin
                .get_or_init(|| Arc::new(GuestOrigin::new(buffer.address, buffer.pool_size)));
            return Ok(Some(buffer));
        }

        let supports_sparse = ctx.caps.core.sparse_binding != 0
            && ctx.caps.core.sparse_residency_buffer != 0
            && ctx.caps.core.sparse_residency_aliased != 0;
        if !supports_sparse {
            return Ok(None);
        }

        let aligned_start = file_offset & !(SPARSE_ALIGN - 1);
        let base_offset = file_offset - aligned_start;
        let aligned_end = end_offset
            .checked_next_multiple_of(SPARSE_ALIGN)
            .ok_or(Error::Invalid("sparse host import aligned end overflow"))?;
        if aligned_end > memfd_len {
            return Ok(None);
        }
        let sparse_size = aligned_end - aligned_start;
        let aligned_ptr_addr = (canonical_base.as_ptr() as usize)
            .checked_add(aligned_start as usize)
            .ok_or(Error::Invalid(
                "sparse host import canonical pointer overflow",
            ))?;

        let handle = match ctx.renderer.create_sparse_host_buffer(sparse_size, usage) {
            Ok(handle) => handle,
            Err(result) => {
                if !DECLINE_WARNED.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "nvn.host_import: create_sparse_host_buffer declined ({result:?}) sparse_bytes={sparse_size}; falling back"
                    );
                }
                return Ok(None);
            }
        };
        let address = unsafe {
            ctx.vk
                .get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(handle))
        };
        if address == 0 || (address + base_offset) & 0xFFF != 0 {
            unsafe { ctx.vk.destroy_buffer(handle, None) };
            return Ok(None);
        }
        let bind_fence = match unsafe { ctx.vk.create_fence(&vk::FenceCreateInfo::default(), None) }
        {
            Ok(fence) => fence,
            Err(err) => {
                unsafe { ctx.vk.destroy_buffer(handle, None) };
                return Err(err.into());
            }
        };

        let device_id = Arc::as_ptr(ctx) as usize;
        let total_chunks = (last_chunk - first_chunk + 1) as usize;
        let mut initial_bind = Vec::new();
        let mut unbacked_chunks = Vec::new();
        let mut backed = Vec::new();
        let mut pinned_bytes = 0u64;
        let mut fallback = false;

        for c in first_chunk..=last_chunk {
            let seg_lo = (c * CHUNK_SIZE).max(aligned_start);
            let seg_hi = ((c + 1) * CHUNK_SIZE).min(memfd_len).min(aligned_end);
            let eager = size <= SMALL_STRADDLER_EAGER_BYTES
                || find_live_chunk(device_id, memfd, c, &chunk_epochs).is_some()
                || range_first_data(memfd, seg_lo, seg_hi).is_some();
            if eager {
                match acquire_chunk(
                    ctx,
                    usage,
                    canonical_base,
                    memfd,
                    memfd_len,
                    c,
                    &chunk_epochs,
                    &chunk_live_exports,
                    &slab_owner,
                )? {
                    Some(chunk) => {
                        pinned_bytes += seg_hi.saturating_sub(seg_lo);
                        initial_bind.push((c, chunk));
                    }
                    None => {
                        fallback = true;
                        break;
                    }
                }
            } else {
                unbacked_chunks.push(c);
            }
        }

        if fallback
            || SparseHostPool::bind_chunk_list(
                ctx,
                handle,
                bind_fence,
                aligned_start,
                aligned_end,
                &initial_bind,
            )
            .is_err()
        {
            unsafe {
                ctx.vk.destroy_buffer(handle, None);
                ctx.vk.destroy_fence(bind_fence, None);
            }
            return Ok(None);
        }

        for (_, chunk) in initial_bind {
            backed.push(chunk);
        }
        let backed_count = backed.len();
        let flags = backed
            .first()
            .map(|c| c.flags())
            .unwrap_or_else(|| default_host_import_flags(ctx));
        let has_unbacked = !unbacked_chunks.is_empty();
        let sparse = Arc::new(SparseHostPool {
            ctx: ctx.clone(),
            buffer: handle,
            bind_fence,
            flags,
            device_id,
            memfd,
            memfd_len,
            canonical_base: canonical_base.as_ptr() as usize,
            aligned_start,
            aligned_end,
            chunk_epochs,
            chunk_live_exports,
            usage,
            live: AtomicBool::new(true),
            has_unbacked: AtomicBool::new(has_unbacked),
            state: Mutex::new(SparseState {
                backed,
                unbacked_chunks,
            }),
            slab_owner,
            _pool_pin: pool_pin,
        });
        if has_unbacked {
            SPARSE_UNBACKED_COUNT.fetch_add(1, Ordering::AcqRel);
            sparse_pools_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(Arc::downgrade(&sparse));
        }

        let live = LIVE_BOS.load(Ordering::Relaxed);
        eprintln!(
            "nvn.host_import: placement=dmabuf-sparse pool_bytes={size} backed_chunks={backed_count}/{total_chunks} pinned_bytes={pinned_bytes} file_offset={file_offset:#x} live_dmabuf_bos={live}"
        );

        let memory = Memory::host_imported_sparse(ctx, sparse, canonical_ptr, size);
        let pool_bda = address + base_offset;
        let buffer = Arc::new(Self {
            plans: Default::default(),
            guest_origin: Default::default(),
            ctx: ctx.clone(),
            handle,
            memory,
            size: sparse_size,
            pool_size: size,
            address,
            base_offset,
            conditional: false,
            host: true,
            raw_host: Some(aligned_ptr_addr),
            arena: Default::default(),
            publication: Default::default(),
        });
        buffer
            .guest_origin
            .get_or_init(|| Arc::new(GuestOrigin::new(pool_bda, buffer.pool_size)));
        Ok(Some(buffer))
    }
}

impl Device {
    /// Minimum alignment required for direct-coherent DMA-BUF guest pool imports, or `None`.
    pub fn host_import_alignment(&self) -> Option<u64> {
        self.context().renderer.host_import_alignment()
    }

    /// Create a direct-coherent pool backed by `shared.canonical` (`memfd` via `/dev/udmabuf`
    /// and `VK_EXT_external_memory_dma_buf`). Returns `Ok(None)` when driver qualification declines import.
    #[track_caller]
    #[allow(clippy::too_many_arguments)]
    pub fn pool_host_imported(
        &self,
        canonical_base: NonNull<u8>,
        canonical_ptr: NonNull<u8>,
        memfd_len: u64,
        size: u64,
        memfd: i32,
        file_offset: u64,
        chunk_epochs: Arc<[AtomicU64]>,
        chunk_live_exports: Arc<[AtomicUsize]>,
        slab_owner: Arc<dyn Any + Send + Sync>,
        pool_pin: Arc<dyn Any + Send + Sync>,
    ) -> Result<Option<Pool>, Error> {
        Ok(Buffer::host_imported(
            self.context(),
            canonical_base,
            canonical_ptr,
            memfd_len,
            size,
            memfd,
            file_offset,
            chunk_epochs,
            chunk_live_exports,
            slab_owner,
            pool_pin,
        )?
        .map(Pool))
    }
}
