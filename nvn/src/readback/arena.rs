//! Persistently mapped coherent pages. A slice is recycled after both the
//! recording's physical lifetime and its CPU reader have surrendered it.
use crate::{
    Error,
    allocation::{Buffer, Span},
    context::Context,
};
use ash::vk::Handle;
use std::{
    collections::BTreeMap,
    ptr::NonNull,
    sync::{Arc, Mutex, Weak},
};

const MIN: u64 = 256;
const MAX: u64 = 1 << 20;
const CLASSES: usize = (MAX.ilog2() - MIN.ilog2() + 1) as usize;
const PAGE_BYTES: u64 = 128 * 1024;

#[derive(Default)]
pub(crate) struct Arena(Arc<Mutex<Pages>>);

#[derive(Default)]
struct Pages {
    available: [BTreeMap<u64, (Arc<Page>, u64)>; CLASSES],
    leases: u64,
    bytes: u64,
    pages: u64,
    dedicated: u64,
    dedicated_bytes: u64,
}

struct Page {
    buffer: Arc<Buffer>,
    data: NonNull<u8>,
}

// A Page's mapping never changes. Writers use disjoint live leases; CPU reads
// only follow physical completion and a HOST_READ release of that exact span.
unsafe impl Send for Page {}
unsafe impl Sync for Page {}

impl Page {
    #[track_caller]
    fn new(ctx: &Arc<Context>, bytes: u64) -> Result<Arc<Self>, Error> {
        let buffer = Buffer::readback(ctx, bytes)?;
        let data = buffer.map_readback()?;
        Ok(Arc::new(Self { buffer, data }))
    }
}

#[derive(Clone)]
pub(crate) struct Slice(Arc<Lease>);

struct Lease {
    span: Span,
    page: Arc<Page>,
    recycle: Option<Recycle>,
}

struct Recycle {
    pages: Weak<Mutex<Pages>>,
    class: usize,
    bit: u64,
    mask: u64,
}

impl Slice {
    pub(crate) fn span(&self) -> &Span {
        &self.0.span
    }

    /// # Safety
    /// The exact host release has physically completed, and no further GPU
    /// execution can write this slice while the caller owns the CPU view.
    pub(super) unsafe fn bytes_completed(&self) -> &[u8] {
        let span = self.span();
        unsafe { self.range_completed(0, span.len) }
    }

    /// Only the requested bytes need to have been initialized by a copy.
    /// The same completion and exclusivity contract applies.
    pub(crate) unsafe fn range_completed(&self, offset: u64, len: u64) -> &[u8] {
        let span = self.span();
        assert!(offset <= span.len && len <= span.len - offset);
        unsafe {
            std::slice::from_raw_parts(
                self.0
                    .page
                    .data
                    .as_ptr()
                    .add((span.offset + offset) as usize),
                len as usize,
            )
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(recycle) = &self.recycle else { return };
        let Some(owner) = recycle.pages.upgrade() else {
            return;
        };
        let retired = {
            let mut pages = owner.lock().unwrap();
            let bucket = &mut pages.available[recycle.class];
            let key = self.page.buffer.handle.as_raw();
            let (_, available) = bucket.entry(key).or_insert_with(|| (self.page.clone(), 0));
            debug_assert_eq!(*available & recycle.bit, 0);
            *available |= recycle.bit;
            // Keep one warm full page per class at most. A partially free
            // page remains indexed until its last region returns or is lent.
            if *available == recycle.mask && bucket.len() > 1 {
                bucket.remove(&key)
            } else {
                None
            }
        };
        drop(retired);
    }
}

impl Arena {
    #[track_caller]
    pub(crate) fn take(&self, ctx: &Arc<Context>, bytes: u64, align: u64) -> Result<Slice, Error> {
        if bytes == 0 {
            return Err(Error::Invalid("empty readback allocation"));
        }
        let stride = if align.is_power_of_two() {
            bytes
                .max(align)
                .max(MIN)
                .checked_next_power_of_two()
                .filter(|&n| n <= MAX)
        } else {
            None
        };
        let mut state = self.0.lock().unwrap();
        let (page, offset, recycle) = if let Some(stride) = stride {
            let class = (stride.ilog2() - MIN.ilog2()) as usize;
            let slots = (PAGE_BYTES / stride).clamp(1, 64) as u32;
            let mask = u64::MAX >> (64 - slots);
            if state.available[class].is_empty() {
                // Physical allocation does not block a CPU reader returning
                // a previous lease to another page.
                drop(state);
                let page = Page::new(ctx, stride * u64::from(slots))?;
                state = self.0.lock().unwrap();
                state.pages += 1;
                state.available[class].insert(page.buffer.handle.as_raw(), (page, mask));
            }
            let mut entry = state.available[class].first_entry().unwrap();
            let (page, available) = entry.get_mut();
            let slot = available.trailing_zeros();
            let bit = 1 << slot;
            *available &= !bit;
            let page = page.clone();
            if *available == 0 {
                entry.remove();
            }
            let recycle = Recycle {
                pages: Arc::downgrade(&self.0),
                class,
                bit,
                mask,
            };
            (page, stride * u64::from(slot), Some(recycle))
        } else {
            drop(state);
            let page = Page::new(ctx, bytes)?;
            state = self.0.lock().unwrap();
            (page, 0, None)
        };
        state.leases += 1;
        state.bytes += bytes;
        if recycle.is_none() {
            state.dedicated += 1;
            state.dedicated_bytes += bytes;
        }
        if state.leases.is_multiple_of(256) {
            platform::frame_trace::event(
                "nvn_readback_arena",
                format_args!(
                    "leases={} requested_bytes={} pooled_pages={} dedicated_leases={} dedicated_bytes={}",
                    state.leases, state.bytes, state.pages, state.dedicated, state.dedicated_bytes,
                ),
            );
        }
        drop(state);
        Ok(Slice(Arc::new(Lease {
            span: Span {
                buffer: page.buffer.clone(),
                offset,
                len: bytes,
            },
            page,
            recycle,
        })))
    }
}
