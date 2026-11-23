//! Optional ownership is globally bounded; physical consumers remain independent.
use super::words::{Form, Shadow};
use crate::{Error, allocation::Buffer, context::Context};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

#[derive(Default)]
pub(crate) struct Counts {
    retained: AtomicU64,
    live_bytes: AtomicU64,
    live_buffers: AtomicU64,
    allocations: AtomicU64,
    recycled: AtomicU64,
    lends: AtomicU64,
    publications: AtomicU64,
    written: AtomicU64,
    initialized: AtomicU64,
    declined: AtomicU64,
    unretained: AtomicU64,
    unretained_bytes: AtomicU64,
}
impl Counts {
    pub(super) fn write(&self, bytes: u64) {
        self.written.fetch_add(bytes, Relaxed);
    }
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

pub(super) struct Slot {
    pub buffer: Arc<Buffer>,
    pub len: usize,
    pub shadow: Shadow,
    pub counts: Arc<Counts>,
    charge: u64,
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.counts.retained.fetch_sub(self.charge, Relaxed);
    }
}

#[derive(Default)]
struct Retired {
    sizes: BTreeMap<(u64, Form), VecDeque<Slot>>,
    charge: u64,
    count: usize,
    bytes: u64,
    checks: u64,
    busy: u64,
}
impl Retired {
    fn push(&mut self, slot: Slot) {
        self.charge += slot.charge;
        self.count += 1;
        self.bytes += slot.buffer.size;
        self.sizes
            .entry((slot.buffer.size, slot.shadow.form()))
            .or_default()
            .push_back(slot);
    }
    fn take(&mut self, size: u64, form: Form) -> Option<Slot> {
        let key = (size, form);
        let slots = self.sizes.get_mut(&key)?;
        // Bound retirement work while earlier native consumers remain active.
        for _ in 0..slots.len().min(32) {
            let slot = slots.pop_front().unwrap();
            self.checks += 1;
            if Arc::strong_count(&slot.buffer) == 1 {
                self.charge -= slot.charge;
                self.count -= 1;
                self.bytes -= slot.buffer.size;
                if slots.is_empty() {
                    self.sizes.remove(&key);
                }
                return Some(slot);
            }
            self.busy += 1;
            slots.push_back(slot);
        }
        None
    }
    fn evict(&mut self) -> Option<Slot> {
        loop {
            let mut size = self.sizes.last_entry()?;
            if let Some(slot) = size.get_mut().pop_front() {
                self.charge -= slot.charge;
                self.count -= 1;
                self.bytes -= slot.buffer.size;
                return Some(slot);
            }
            size.remove();
        }
    }
}

#[derive(Default)]
pub(crate) struct Store {
    retired: Mutex<Retired>,
    counts: Arc<Counts>,
    dormant: super::retirement::Retirement,
}

impl Store {
    // Native bytes, bounded original bank words or dense shadow, and slot metadata.
    const LIMIT: u64 = 256 << 20;

    pub(super) fn nominate(&self, owner: &Arc<dyn super::DormantInputs>) -> bool {
        self.dormant.nominate(owner)
    }

    pub(super) fn retire(&self, slot: Slot) {
        self.retired.lock().unwrap().push(slot);
    }

    pub(super) fn acquire(
        &self,
        ctx: &Arc<Context>,
        len: usize,
        form: Form,
    ) -> Result<Option<Slot>, Error> {
        let size = (len as u64).next_multiple_of(256);
        if let Some(slot) = self.retired.lock().unwrap().take(size, form) {
            self.counts.recycled.fetch_add(1, Relaxed);
            return Ok(Some(slot));
        }
        // Eviction drops optional cache ownership, never the native lease.
        // Release idle storage before asking the driver for more local memory.
        let pressure = ctx
            .renderer
            .device_memory_budget()
            .is_some_and(|[used, budget]| budget.saturating_sub(used) < 256 << 20);
        let charge = size.saturating_mul(5).saturating_add(256);
        if pressure || self.counts.retained.load(Relaxed).saturating_add(charge) > Self::LIMIT {
            // The original dormant owners release only optional publications.
            // No store lock or physical consumer lease crosses this callback.
            self.dormant.reclaim();
            if let Some(slot) = self.retired.lock().unwrap().take(size, form) {
                self.counts.recycled.fetch_add(1, Relaxed);
                return Ok(Some(slot));
            }
        }
        let mut retired = self.retired.lock().unwrap();
        let mut released = Vec::new();
        let mut releasing = 0;
        while retired.count != 0
            && (pressure
                || self
                    .counts
                    .retained
                    .load(Relaxed)
                    .saturating_sub(releasing)
                    .saturating_add(charge)
                    > Self::LIMIT)
        {
            let slot = retired.evict().unwrap();
            releasing += slot.charge;
            released.push(slot);
        }
        drop(retired);
        drop(released);
        if self
            .counts
            .retained
            .fetch_update(Relaxed, Relaxed, |used| {
                (used.saturating_add(charge) <= Self::LIMIT).then_some(used + charge)
            })
            .is_err()
        {
            self.counts.declined.fetch_add(1, Relaxed);
            return Ok(None);
        }
        let buffer = match Buffer::shader_data(ctx, size) {
            Ok(buffer) => buffer,
            Err(error) => {
                self.counts.retained.fetch_sub(charge, Relaxed);
                return Err(error);
            }
        };
        let pointer = match buffer.memory.mapped() {
            Ok(pointer) => pointer,
            Err(error) => {
                self.counts.retained.fetch_sub(charge, Relaxed);
                return Err(error);
            }
        };
        assert!(
            buffer
                .arena
                .set(crate::upload_arena::Mapped::publication(pointer))
                .is_ok()
        );
        crate::upload_arena::Mapped::exclusive(&buffer, |bytes| bytes.fill(0))?;
        self.counts.initialized.fetch_add(size, Relaxed);
        self.counts.allocations.fetch_add(1, Relaxed);
        self.counts.live_bytes.fetch_add(size, Relaxed);
        self.counts.live_buffers.fetch_add(1, Relaxed);
        assert!(
            buffer
                .publication
                .set(PhysicalCharge {
                    bytes: size,
                    counts: self.counts.clone()
                })
                .is_ok()
        );
        Ok(Some(Slot {
            buffer,
            len,
            shadow: Shadow::new(form, size as usize),
            counts: self.counts.clone(),
            charge,
        }))
    }

    pub(super) fn unretained(&self, bytes: u64, writes: u64) {
        self.counts.unretained.fetch_add(1, Relaxed);
        self.counts.unretained_bytes.fetch_add(bytes, Relaxed);
        self.counts.initialized.fetch_add(bytes, Relaxed);
        self.counts.written.fetch_add(writes, Relaxed);
        self.published();
    }

    pub(super) fn lent(&self) {
        let n = self.counts.lends.fetch_add(1, Relaxed) + 1;
        if n.is_multiple_of(1024) {
            self.report();
        }
    }
    pub(super) fn published(&self) {
        let n = self.counts.publications.fetch_add(1, Relaxed) + 1;
        if n.is_multiple_of(1024) {
            self.report();
        }
    }
    fn report(&self) {
        if !platform::frame_trace::event_enabled("nvn_data_publication") {
            return;
        }
        let retired = self.retired.lock().unwrap();
        let c = &self.counts;
        platform::frame_trace::event(
            "nvn_data_publication",
            format_args!(
                "lends={} publications={} written_bytes={} initialized_bytes={} allocations={} recycled={} budget_declines={} retained_charge_bytes={} physical_live_bytes={} physical_live_buffers={} retired_slots={} retired_bytes={} retirement_checks={} retirement_busy={} unretained_publications={} unretained_payload_bytes={} {}",
                c.lends.load(Relaxed),
                c.publications.load(Relaxed),
                c.written.load(Relaxed),
                c.initialized.load(Relaxed),
                c.allocations.load(Relaxed),
                c.recycled.load(Relaxed),
                c.declined.load(Relaxed),
                c.retained.load(Relaxed),
                c.live_bytes.load(Relaxed),
                c.live_buffers.load(Relaxed),
                retired.count,
                retired.bytes,
                retired.checks,
                retired.busy,
                c.unretained.load(Relaxed),
                c.unretained_bytes.load(Relaxed),
                self.dormant,
            ),
        );
    }
}
