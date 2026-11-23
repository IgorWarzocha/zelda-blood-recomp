//! Packed CPU snapshots usable directly by the texture producer. A
//! catalogue may retain unused snapshots much longer than a queue job.
use super::seed::Geometry;
use crate::{
    Error, Preparation, TextureInfo,
    allocation::{Buffer, Span},
    context::Context,
    guest_layout::{Layout, TexDesc},
};
use std::{
    mem::MaybeUninit,
    ptr::NonNull,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

const BYTES: u64 = 256 << 20;
const PAGES: usize = 256;
const PAGE: u64 = 4 << 20;
const MIN_SLOT: u64 = 256;

/// A private upload slot reserved before the ordered CPU source observation.
/// No command or visible bytes exist until the exact capture succeeds.
pub struct PackedSeedReservation {
    geometry: Geometry,
    slot: Slot,
}

/// Immutable packed bytes and their original compatible device geometry.
/// No guest byte authority follows from this retained upload.
pub struct PackedSeed {
    pub(crate) geometry: Geometry,
    pub(crate) source: Arc<Packed>,
}

impl PackedSeedReservation {
    pub fn capture(
        self,
        fill: impl for<'a> FnOnce(&'a mut [MaybeUninit<u8>]) -> Option<&'a [u8]>,
    ) -> Option<PackedSeed> {
        Some(PackedSeed {
            geometry: self.geometry,
            source: self.slot.capture(fill)?,
        })
    }
}

impl PackedSeed {
    pub fn bytes(&self) -> &[u8] {
        self.source.bytes()
    }

    pub fn info(&self) -> TextureInfo {
        self.geometry.info
    }
}

impl Preparation {
    /// Optional placement; the original RAM snapshot stays available on
    /// unsupported inputs or pressure. No guest bytes are observed here.
    pub fn reserve_packed_texture_seed(
        &self,
        info: TextureInfo,
        desc: &TexDesc,
        geom: &Layout,
        bytes: usize,
    ) -> Option<PackedSeedReservation> {
        let ctx = self.context();
        let geometry = Geometry::admit(
            info,
            desc,
            geom,
            bytes,
            ctx.caps.core.texture_compression_astc_ldr != 0,
        )
        .ok()?
        .ok()?;
        Some(PackedSeedReservation {
            geometry,
            slot: self.0.seeds.packed.reserve(ctx, bytes)?,
        })
    }
}

#[derive(Default)]
pub(crate) struct Bank(Mutex<State>);

#[derive(Default)]
struct State {
    pages: Vec<Arc<Page>>,
    reserved: u64,
    transitioning: usize,
    pressure: u64,
    allocation_failures: u64,
    unavailable: bool,
}

struct Page {
    buffer: Arc<Buffer>,
    ptr: NonNull<u8>,
    size_class: u64,
    count: u32,
    live: AtomicU64,
}

// A Slot exclusively owns its byte range from reservation until its final
// CPU or Vulkan consumer drops. The original mapping outlives every Slot.
unsafe impl Send for Page {}
unsafe impl Sync for Page {}

struct Slot {
    page: Arc<Page>,
    index: u32,
    bytes: usize,
}

pub(crate) struct Packed {
    slot: Slot,
    span: Span,
}

impl Bank {
    fn reserve(&self, ctx: &Arc<Context>, bytes: usize) -> Option<Slot> {
        let size_class = (bytes as u64).checked_next_power_of_two()?.max(MIN_SLOT);
        let count = (PAGE / size_class).clamp(1, 64) as u32;
        let capacity = size_class * u64::from(count);
        loop {
            let retired = {
                let mut state = self.0.lock().unwrap();
                if state.unavailable {
                    return None;
                }
                for page in &state.pages {
                    if page.size_class == size_class
                        && let Some(slot) = page.take(bytes)
                    {
                        return Some(slot);
                    }
                }
                if state.reserved + capacity <= BYTES
                    && state.pages.len() + state.transitioning < PAGES
                {
                    state.reserved += capacity;
                    state.transitioning += 1;
                    break;
                }
                let Some(i) = state.pages.iter().position(|p| Arc::strong_count(p) == 1) else {
                    state.pressure += 1;
                    if state.pressure.is_power_of_two() {
                        eprintln!(
                            "nvn: mapped packed capture declines={} reserved_bytes={} pages={} request={bytes}",
                            state.pressure,
                            state.reserved,
                            state.pages.len(),
                        );
                    }
                    return None;
                };
                state.transitioning += 1;
                state.pages.swap_remove(i)
            };
            let returned = retired.buffer.size;
            drop(retired);
            let mut state = self.0.lock().unwrap();
            state.reserved -= returned;
            state.transitioning -= 1;
        }
        // Allocation is outside both the pool and the address-space loan.
        // A page being created or returned still consumes physical capacity.
        let result = Page::allocate(ctx, size_class, count, capacity);
        let mut state = self.0.lock().unwrap();
        state.transitioning -= 1;
        match result {
            Ok(page) => {
                let slot = page
                    .take(bytes)
                    .expect("new packed capture page has a slot");
                state.pages.push(page);
                Some(slot)
            }
            Err(error) => {
                state.reserved -= capacity;
                if matches!(error, Error::NoDevice(_)) {
                    state.unavailable = true;
                }
                state.allocation_failures += 1;
                if state.allocation_failures.is_power_of_two() {
                    eprintln!(
                        "nvn: mapped packed capture allocation declines={} bytes={capacity}: {error:?}",
                        state.allocation_failures,
                    );
                }
                None
            }
        }
    }
}

impl Page {
    fn allocate(
        ctx: &Arc<Context>,
        size_class: u64,
        count: u32,
        capacity: u64,
    ) -> Result<Arc<Self>, Error> {
        let buffer = Buffer::packed_capture(ctx, capacity)?;
        let ptr = buffer.memory.mapped()?;
        Ok(Arc::new(Self {
            buffer,
            ptr,
            size_class,
            count,
            live: AtomicU64::new(0),
        }))
    }

    // Only the bank owner sets bits; consumers independently return slots.
    fn take(self: &Arc<Self>, bytes: usize) -> Option<Slot> {
        let index = self.live.load(Ordering::Acquire).trailing_ones();
        if index >= self.count {
            return None;
        }
        self.live.fetch_or(1 << index, Ordering::AcqRel);
        Some(Slot {
            page: self.clone(),
            index,
            bytes,
        })
    }
}

impl Slot {
    fn offset(&self) -> u64 {
        self.page.size_class * u64::from(self.index)
    }

    fn capture(
        self,
        fill: impl for<'b> FnOnce(&'b mut [MaybeUninit<u8>]) -> Option<&'b [u8]>,
    ) -> Option<Arc<Packed>> {
        let len = self.bytes;
        let padded = len.next_multiple_of(4);
        let offset = self.offset();
        let ptr = unsafe { self.page.ptr.as_ptr().add(offset as usize) };
        let out = unsafe { std::slice::from_raw_parts_mut(ptr.cast::<MaybeUninit<u8>>(), padded) };
        let (bytes, tail) = out.split_at_mut(len);
        let filled = fill(bytes)?;
        if filled.as_ptr() != ptr || filled.len() != len {
            return None;
        }
        tail.write_copy_of_slice(&[0; 3][..tail.len()]);
        let span = Span {
            buffer: self.page.buffer.clone(),
            offset,
            len: padded as u64,
        };
        Some(Arc::new(Packed { slot: self, span }))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.page
            .live
            .fetch_and(!(1 << self.index), Ordering::Release);
    }
}

impl Packed {
    pub fn bytes(&self) -> &[u8] {
        let ptr = unsafe { self.slot.page.ptr.as_ptr().add(self.span.offset as usize) };
        // capture initialized the entire logical span before publication.
        unsafe { std::slice::from_raw_parts(ptr, self.slot.bytes) }
    }

    pub fn span(&self) -> &Span {
        &self.span
    }
}
