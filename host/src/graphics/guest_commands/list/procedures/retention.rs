//! One shared bound covers dormant nominations in the original control book.
//! Physical publication buffers keep their existing global 256MiB charge. A
//! nomination retains only cells and their qualified optional physical products;
//! it owns no old List, Context, descriptor book or control-memory authority.
use super::*;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

#[derive(Default)]
struct Budget {
    cells: AtomicUsize,
    bytes: AtomicUsize,
    peak_cells: AtomicUsize,
    peak_bytes: AtomicUsize,
    nominated: AtomicU64,
    lends: AtomicU64,
    lent_cells: AtomicU64,
    declines: AtomicU64,
    misses: [AtomicU64; 3],
    receipt_misses: AtomicU64,
    no_nominee: AtomicU64,
    recorded_cells: AtomicU64,
    without_control_cells: AtomicU64,
    evictions: AtomicU64,
    attempts: AtomicU64,
    partial: AtomicU64,
    declined_cells: AtomicU64,
}
impl Budget {
    fn claim(&self, cells: usize, bytes: usize) -> bool {
        let Ok(previous) = self.bytes.try_update(Relaxed, Relaxed, |used| {
            used.checked_add(bytes)
                .filter(|next| *next <= 4 * 1024 * 1024)
        }) else {
            return false;
        };
        let Ok(previous_cells) = self.cells.try_update(Relaxed, Relaxed, |used| {
            used.checked_add(cells).filter(|next| *next <= 32768)
        }) else {
            self.bytes.fetch_sub(bytes, Relaxed);
            return false;
        };
        self.peak_bytes.fetch_max(previous + bytes, Relaxed);
        self.peak_cells.fetch_max(previous_cells + cells, Relaxed);
        true
    }
}

pub(in crate::graphics::guest_commands) struct Nomination {
    generation: u64,
    product: Arc<Product>,
    budget: Arc<Budget>,
    physical: Arc<nvn::DormantReceipt>,
    charged: bool,
}
impl Nomination {
    fn revoke(&mut self) {
        self.physical.revoke();
        if !std::mem::take(&mut self.charged) {
            return;
        }
        self.budget
            .cells
            .fetch_sub(self.product.cells.len(), Relaxed);
        self.budget
            .bytes
            .fetch_sub(self.product.metadata_bytes(), Relaxed);
    }
}
impl Drop for Nomination {
    fn drop(&mut self) {
        self.revoke();
        self.physical.release();
    }
}

/// Arm and release optional physical owners after the original book unlocks.
#[derive(Default)]
pub(in crate::graphics::guest_commands) struct Retirement {
    retired: Vec<Nomination>,
    arm: Option<(Arc<Product>, u64, std::sync::Weak<nvn::DormantReceipt>)>,
}
impl Drop for Retirement {
    fn drop(&mut self) {
        // Return revoked index credits before arming the replacement.
        drop(std::mem::take(&mut self.retired));
        if let Some((product, generation, receipt)) = self.arm.take() {
            product.nominate_inputs(generation, receipt);
        }
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct Registry {
    budget: Arc<Budget>,
    pending: BTreeMap<u64, Nomination>,
    order: BTreeMap<u64, u64>,
}
impl Registry {
    pub fn record(&self, cells: usize, control: bool) {
        if cells != 0 {
            self.budget.recorded_cells.fetch_add(cells as u64, Relaxed);
            if !control {
                self.budget
                    .without_control_cells
                    .fetch_add(cells as u64, Relaxed);
            }
        }
    }
    /// The original book has just revoked this exact handle. Return a displaced
    /// nomination so its native resources are destroyed after that book unlocks.
    pub fn retire(&mut self, generation: u64, list: &List) -> Retirement {
        let mut work = Retirement::default();
        let (Some(control), Some(product)) = (list.control, list.procedures.as_ref()) else {
            return work;
        };
        if self
            .pending
            .get(&control)
            .is_some_and(|old| old.generation >= generation)
        {
            return work;
        }
        if let Some(mut old) = self.pending.remove(&control) {
            self.order.remove(&old.generation);
            old.revoke();
            work.retired.push(old);
        }
        while !self
            .budget
            .claim(product.cells.len(), product.metadata_bytes())
        {
            let Some((_, control)) = self.order.pop_first() else {
                self.budget.declines.fetch_add(1, Relaxed);
                return work;
            };
            let mut old = self.pending.remove(&control).unwrap();
            old.revoke();
            work.retired.push(old);
            self.budget.evictions.fetch_add(1, Relaxed);
        }
        let physical = Arc::new(nvn::DormantReceipt::default());
        work.arm = Some((product.clone(), generation, Arc::downgrade(&physical)));
        self.budget.nominated.fetch_add(1, Relaxed);
        self.order.insert(generation, control);
        self.pending.insert(
            control,
            Nomination {
                generation,
                product: product.clone(),
                budget: self.budget.clone(),
                physical,
                charged: true,
            },
        );
        work
    }
    /// Admit the actual control-memory replacement, not a bare future lookup.
    /// Unused nominations stay in this persistent owner when a short recorder
    /// consumes only the first slot of a much larger supplied control range.
    pub fn admit(&self, start: u64, end: u64, generation: u64) -> Receipt {
        Receipt {
            start,
            end,
            generation,
            book: self.budget.clone(),
        }
    }
    /// All qualification is immutable metadata. The returned owner carries
    /// every displaced physical product out of the book before destruction.
    pub fn adopt(
        &mut self,
        control: u64,
        receipt: Option<&Receipt>,
        current: Arc<Product>,
        draft: &mut Draft,
    ) -> Applied {
        let mut applied = Applied {
            product: current,
            nomination: None,
            retired: Vec::new(),
        };
        let Some(receipt) = receipt.filter(|r| {
            Arc::ptr_eq(&r.book, &self.budget) && r.start <= control && control < r.end
        }) else {
            self.budget.receipt_misses.fetch_add(1, Relaxed);
            return applied;
        };
        let Some(candidate) = self.pending.get(&control) else {
            self.budget.no_nominee.fetch_add(1, Relaxed);
            return applied;
        };
        if candidate.generation > receipt.generation {
            self.budget.receipt_misses.fetch_add(1, Relaxed);
            return applied;
        }
        let mut candidate = self.pending.remove(&control).unwrap();
        self.order.remove(&candidate.generation);
        candidate.revoke();
        self.budget.attempts.fetch_add(1, Relaxed);
        let reason = candidate.product.mismatch(&applied.product);
        if let Some(reason) = reason {
            self.budget.misses[reason].fetch_add(1, Relaxed);
        }
        let mut lent = 0;
        if reason != Some(0) {
            (lent, applied.retired) = candidate.product.install(
                Arc::get_mut(&mut applied.product).expect("newly captured procedure product"),
                draft,
            );
        }
        if lent != 0 {
            self.budget.lends.fetch_add(1, Relaxed);
            self.budget.lent_cells.fetch_add(lent as u64, Relaxed);
            if reason.is_some() {
                self.budget.partial.fetch_add(1, Relaxed);
            }
        }
        self.budget
            .declined_cells
            .fetch_add((applied.product.cells.len() - lent) as u64, Relaxed);
        applied.nomination = Some(candidate);
        applied
    }
}
impl std::fmt::Display for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let c = &self.budget;
        write!(
            f,
            "control_procedure_nominated={} control_procedure_lends={} control_procedure_cells_lent={} control_procedure_budget_declines={} control_procedure_device_misses={} control_procedure_length_misses={} control_procedure_shape_misses={} control_procedure_pending_cells={} control_procedure_peak_cells={} control_procedure_pending_metadata_bytes={} control_procedure_peak_metadata_bytes={} control_procedure_receipt_misses={} control_procedure_no_nominee={} control_procedure_recorded_cells={} control_procedure_without_control_cells={} control_procedure_evictions={} control_procedure_attempts={} control_procedure_partial_lends={} control_procedure_cells_declined={}",
            c.nominated.load(Relaxed),
            c.lends.load(Relaxed),
            c.lent_cells.load(Relaxed),
            c.declines.load(Relaxed),
            c.misses[0].load(Relaxed),
            c.misses[1].load(Relaxed),
            c.misses[2].load(Relaxed),
            c.cells.load(Relaxed),
            c.peak_cells.load(Relaxed),
            c.bytes.load(Relaxed),
            c.peak_bytes.load(Relaxed),
            c.receipt_misses.load(Relaxed),
            c.no_nominee.load(Relaxed),
            c.recorded_cells.load(Relaxed),
            c.without_control_cells.load(Relaxed),
            c.evictions.load(Relaxed),
            c.attempts.load(Relaxed),
            c.partial.load(Relaxed),
            c.declined_cells.load(Relaxed)
        )
    }
}

pub(in crate::graphics::guest_commands) struct Receipt {
    start: u64,
    end: u64,
    generation: u64,
    book: Arc<Budget>,
}

pub(in crate::graphics::guest_commands) struct Applied {
    pub product: Arc<Product>,
    nomination: Option<Nomination>,
    retired: Vec<Cell>,
}

impl Applied {
    pub(in crate::graphics::guest_commands) fn has_retired(&self) -> bool {
        self.nomination.is_some() || !self.retired.is_empty()
    }
}
