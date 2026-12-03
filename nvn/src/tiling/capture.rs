//! Packed CPU snapshots usable directly by the texture producer. A
//! catalogue may retain unused snapshots much longer than a queue job.
use super::seed::Geometry;
use crate::{
    Error, Preparation, TextureInfo,
    allocation::{Buffer, Span},
    context::Context,
    guest_layout::{self, Conversion, Layout, TexDesc},
};
use std::{
    collections::BTreeMap,
    mem::MaybeUninit,
    ops::Range,
    ptr::NonNull,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

// System memory, not BAR/VRAM. Captures replace existing RAM snapshots;
// catalogue retention, producer jobs and idle pages share this ceiling.
const BASE_BYTES: u64 = 192 << 20;
const MAX_BYTES: u64 = 256 << 20;
const SYSTEM_RESERVE: u64 = 4 << 30;
const PAGES: usize = 768;
const IDLE_BYTES: u64 = 32 << 20;
const MAX_IDLE_PAGE_BYTES: u64 = 4 << 20;
const MAX_LINEAR: u64 = 128 << 20;

/// A private upload slot reserved before the ordered CPU source observation.
/// No command or visible bytes exist until the exact capture succeeds.
pub struct PackedSeedReservation {
    info: TextureInfo,
    desc: TexDesc,
    layout: Layout,
    geometry: Option<Geometry>,
    slot: Slot,
}

/// Immutable packed bytes and their original compatible device geometry.
/// No guest byte authority follows from this retained upload.
pub struct PackedSeed {
    pub(crate) info: TextureInfo,
    pub(crate) desc: TexDesc,
    pub(crate) layout: Layout,
    pub(crate) geometry: Option<Geometry>,
    pub(crate) source: Arc<Packed>,
}

impl PackedSeedReservation {
    pub fn capture(
        mut self,
        fill: impl for<'a> FnOnce(&'a mut [MaybeUninit<u8>]) -> Option<&'a [u8]>,
    ) -> Result<PackedSeed, Self> {
        let Some(span) = self.slot.capture(fill) else {
            return Err(self);
        };
        Ok(PackedSeed {
            info: self.info,
            desc: self.desc,
            layout: self.layout,
            geometry: self.geometry,
            source: Arc::new(Packed {
                span,
                slot: self.slot,
            }),
        })
    }
}

impl PackedSeed {
    pub fn bytes(&self) -> &[u8] {
        self.source.bytes()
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
    ) -> Result<PackedSeedReservation, &'static str> {
        let ctx = self.context();
        let native_astc = ctx.caps.core.texture_compression_astc_ldr != 0;
        let geometry = match self
            .private_seed_geometry(info, desc, geom, bytes)
            .map_err(|_| "geometry")?
        {
            Ok(geometry) => Some(geometry),
            Err(reason) => {
                let format = guest_layout::format_info(desc.format).map_err(|_| "geometry")?;
                if !desc.is_linear()
                    || geom.size > MAX_LINEAR
                    || format.expand_rgb
                    || format.conversion != Conversion::None
                    || (!native_astc && crate::astc::Format::of(info.format).is_some())
                {
                    return Err(reason);
                }
                None
            }
        };
        Ok(PackedSeedReservation {
            info,
            desc: *desc,
            layout: *geom,
            geometry,
            slot: self.0.seeds.packed.reserve(ctx, bytes)?,
        })
    }
}

#[derive(Default)]
pub(crate) struct Bank(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    pages: Vec<Arc<Page>>,
    reserved: u64,
    allocating: u64,
    transitioning: usize,
    pressure: u64,
    allocation_failures: u64,
    unavailable: bool,
    headroom: Option<(Instant, u64)>,
}

struct Page {
    buffer: Arc<Buffer>,
    ptr: NonNull<u8>,
    free: Mutex<Free>,
    used: AtomicU64,
}

// A Slot exclusively owns its byte range from reservation until its final
// CPU or Vulkan consumer drops. The original mapping outlives every Slot.
unsafe impl Send for Page {}
unsafe impl Sync for Page {}

struct Slot {
    page: Option<Arc<Page>>,
    bank: Weak<Mutex<State>>,
    range: Range<u64>,
    bytes: usize,
}

pub(crate) struct Packed {
    span: Span,
    slot: Slot,
}

impl Bank {
    fn reserve(&self, ctx: &Arc<Context>, bytes: usize) -> Result<Slot, &'static str> {
        let aligned = (bytes as u64)
            .checked_next_multiple_of(SLOT_ALIGNMENT)
            .ok_or("size")?;
        if aligned == 0 {
            return Err("size");
        }
        let capacity = match aligned {
            0..=65536 => 512 << 10,
            65537..=524288 => 2 << 20,
            524289..=2097152 => 4 << 20,
            _ => aligned.checked_next_multiple_of(4096).ok_or("size")?,
        };
        loop {
            let retired = {
                let mut state = self.0.lock().unwrap();
                if state.unavailable {
                    return Err("memory-type");
                }
                // Prefer fuller non-empty pages so sparsely-occupied pages drain
                // to zero and release their GTT backing promptly.
                let mut best_used: Option<(usize, u64)> = None;
                let mut best_idle: Option<(usize, u64)> = None;
                for (i, page) in state.pages.iter().enumerate() {
                    let used = page.used.load(Ordering::Relaxed);
                    if page.buffer.size - used < aligned {
                        continue;
                    }
                    if used > 0 {
                        if best_used.is_none_or(|(_, u)| used > u) {
                            best_used = Some((i, used));
                        }
                    } else if best_idle.is_none_or(|(_, cap)| page.buffer.size < cap) {
                        best_idle = Some((i, page.buffer.size));
                    }
                }
                if let Some((i, _)) = best_used
                    && let Some(slot) = state.pages[i].take(&self.0, bytes, aligned)
                {
                    return Ok(slot);
                }
                for (i, page) in state.pages.iter().enumerate() {
                    if Some(i) == best_used.map(|(idx, _)| idx) {
                        continue;
                    }
                    if page.used.load(Ordering::Relaxed) > 0
                        && page.buffer.size >= aligned
                        && let Some(slot) = page.take(&self.0, bytes, aligned)
                    {
                        return Ok(slot);
                    }
                }
                if let Some((i, _)) = best_idle
                    && let Some(slot) = state.pages[i].take(&self.0, bytes, aligned)
                {
                    return Ok(slot);
                }
                let excess = drain_excess_idle(&mut state);
                if !excess.is_empty() {
                    excess
                } else if state.reserved + capacity <= MAX_BYTES
                    && state.pages.len() + state.transitioning < PAGES
                {
                    state.transitioning += 1;
                    break;
                } else {
                    let Some(i) = state.pages.iter().position(|p| Arc::strong_count(p) == 1) else {
                        return Err(state.decline("capacity", bytes as u64));
                    };
                    state.transitioning += 1;
                    vec![state.pages.swap_remove(i)]
                }
            };
            drop_retired(&self.0, retired);
        }
        // Allocation is outside both the pool and the address-space loan.
        // A page being created or returned still consumes physical capacity.
        let mut denial = "capacity";
        let mut charged = 0;
        let result = Page::allocate(ctx, capacity, &mut |physical| {
            let mut state = self.0.lock().unwrap();
            if let Err(reason) = state.charge(physical) {
                denial = state.decline(reason, physical);
                return false;
            }
            charged = physical;
            true
        });
        let mut state = self.0.lock().unwrap();
        state.transitioning -= 1;
        state.allocating -= charged;
        match result {
            Ok(Some(page)) => {
                debug_assert_eq!(charged, page.buffer.memory.bytes);
                let slot = page
                    .take(&self.0, bytes, aligned)
                    .expect("new packed capture page has a slot");
                state.pages.push(page);
                Ok(slot)
            }
            Ok(None) => Err(denial),
            Err(error) => {
                state.reserved -= charged;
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
                Err(if state.unavailable {
                    "memory-type"
                } else {
                    "allocation"
                })
            }
        }
    }
}

impl State {
    fn charge(&mut self, bytes: u64) -> Result<(), &'static str> {
        let next = self.reserved.checked_add(bytes).ok_or("capacity")?;
        if next > MAX_BYTES {
            return Err("capacity");
        }
        if next > BASE_BYTES {
            if self
                .headroom
                .is_none_or(|(at, _)| at.elapsed() >= Duration::from_millis(250))
            {
                let available =
                    platform::memory::memory_headroom().map_or(0, |p| p.available_bytes);
                let credit = available
                    .saturating_sub(SYSTEM_RESERVE)
                    .saturating_sub(self.allocating);
                self.headroom = Some((Instant::now(), credit));
            }
            if self.headroom.is_none_or(|(_, credit)| credit < bytes) {
                return Err("system-headroom");
            }
        }
        if let Some((_, credit)) = &mut self.headroom {
            // Don't reuse a kernel sample as permission for several pages.
            *credit = credit.saturating_sub(bytes);
        }
        self.reserved = next;
        self.allocating += bytes;
        Ok(())
    }

    fn decline(&mut self, reason: &'static str, bytes: u64) -> &'static str {
        self.pressure += 1;
        if self.pressure.is_power_of_two() {
            eprintln!(
                "nvn: mapped packed capture declines={} reason={reason} reserved_bytes={} occupied_bytes={} pages={} request={bytes}",
                self.pressure,
                self.reserved,
                self.pages
                    .iter()
                    .map(|p| p.used.load(Ordering::Relaxed))
                    .sum::<u64>(),
                self.pages.len(),
            );
        }
        reason
    }
}

impl Page {
    fn allocate(
        ctx: &Arc<Context>,
        capacity: u64,
        admit: &mut dyn FnMut(u64) -> bool,
    ) -> Result<Option<Arc<Self>>, Error> {
        let Some(buffer) = Buffer::packed_capture(ctx, capacity, admit)? else {
            return Ok(None);
        };
        let ptr = buffer.memory.mapped()?;
        Ok(Some(Arc::new(Self {
            buffer,
            ptr,
            free: Mutex::new(Free::new(capacity)),
            used: AtomicU64::new(0),
        })))
    }

    fn take(
        self: &Arc<Self>,
        bank: &Arc<Mutex<State>>,
        bytes: usize,
        aligned: u64,
    ) -> Option<Slot> {
        if self.buffer.size - self.used.load(Ordering::Relaxed) < aligned {
            return None;
        }
        let mut free = self.free.lock().unwrap();
        let range = free.take(aligned)?;
        self.used.fetch_add(aligned, Ordering::Relaxed);
        Some(Slot {
            page: Some(self.clone()),
            bank: Arc::downgrade(bank),
            range,
            bytes,
        })
    }
}

impl Slot {
    fn capture(
        &mut self,
        fill: impl for<'b> FnOnce(&'b mut [MaybeUninit<u8>]) -> Option<&'b [u8]>,
    ) -> Option<Span> {
        let len = self.bytes;
        let padded = len.next_multiple_of(4);
        let offset = self.range.start;
        let page = self.page.as_ref().unwrap();
        let ptr = unsafe { page.ptr.as_ptr().add(offset as usize) };
        let out = unsafe { std::slice::from_raw_parts_mut(ptr.cast::<MaybeUninit<u8>>(), padded) };
        let (bytes, tail) = out.split_at_mut(len);
        let filled = fill(bytes)?;
        if filled.as_ptr() != ptr || filled.len() != len {
            return None;
        }
        tail.write_copy_of_slice(&[0; 3][..tail.len()]);
        Some(Span {
            buffer: page.buffer.clone(),
            offset,
            len: padded as u64,
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let page = self.page.take().unwrap();
        let empty = {
            let mut free = page.free.lock().unwrap();
            free.give(self.range.clone());
            let bytes = self.range.end - self.range.start;
            page.used.fetch_sub(bytes, Ordering::AcqRel) == bytes
        };
        // Release our page reference before locking the bank so strong_count
        // drops to 1 immediately and idle sweeping never misses concurrent drops.
        drop(page);
        if empty && let Some(bank) = self.bank.upgrade() {
            release_idle(&bank);
        }
    }
}

fn drain_excess_idle(state: &mut State) -> Vec<Arc<Page>> {
    let mut kept_idle = 0u64;
    let mut retired = Vec::new();
    let mut i = 0;
    while i < state.pages.len() {
        if Arc::strong_count(&state.pages[i]) == 1 {
            let bytes = state.pages[i].buffer.memory.bytes;
            if bytes <= MAX_IDLE_PAGE_BYTES && kept_idle + bytes <= IDLE_BYTES {
                kept_idle += bytes;
                i += 1;
            } else {
                retired.push(state.pages.swap_remove(i));
            }
        } else {
            i += 1;
        }
    }
    state.transitioning += retired.len();
    retired
}

fn drop_retired(bank: &Mutex<State>, retired: Vec<Arc<Page>>) {
    if retired.is_empty() {
        return;
    }
    let count = retired.len();
    let returned: u64 = retired.iter().map(|p| p.buffer.memory.bytes).sum();
    drop(retired);
    let mut state = bank.lock().unwrap_or_else(|e| e.into_inner());
    state.reserved -= returned;
    state.transitioning -= count;
}

fn release_idle(bank: &Mutex<State>) {
    let retired = {
        let mut state = bank.lock().unwrap_or_else(|e| e.into_inner());
        drain_excess_idle(&mut state)
    };
    drop_retired(bank, retired);
}

impl Packed {
    pub fn bytes(&self) -> &[u8] {
        let page = self.slot.page.as_ref().unwrap();
        let ptr = unsafe { page.ptr.as_ptr().add(self.span.offset as usize) };
        // capture initialized the entire logical span before publication.
        unsafe { std::slice::from_raw_parts(ptr, self.slot.bytes) }
    }

    pub fn span(&self) -> &Span {
        &self.span
    }
}

// Exact immutable capture slots in a shared mapped page.
const SLOT_ALIGNMENT: u64 = 256;

struct Free(BTreeMap<u64, u64>);

impl Free {
    fn new(bytes: u64) -> Self {
        Self([(0, bytes)].into())
    }

    fn take(&mut self, bytes: u64) -> Option<Range<u64>> {
        let (&at, &size) = self
            .0
            .iter()
            .filter(|&(_, &size)| size >= bytes)
            .min_by_key(|&(_, &size)| size)?;
        self.0.remove(&at);
        if size > bytes {
            self.0.insert(at + bytes, size - bytes);
        }
        Some(at..at + bytes)
    }

    fn give(&mut self, mut range: Range<u64>) {
        if let Some((&before, &size)) = self.0.range(..range.start).next_back() {
            debug_assert!(before + size <= range.start);
            if before + size == range.start {
                self.0.remove(&before);
                range.start = before;
            }
        }
        if let Some((&after, &size)) = self.0.range(range.start..).next() {
            debug_assert!(range.end <= after);
            if range.end == after {
                self.0.remove(&after);
                range.end += size;
            }
        }
        assert!(
            self.0
                .insert(range.start, range.end - range.start)
                .is_none()
        );
    }
}
