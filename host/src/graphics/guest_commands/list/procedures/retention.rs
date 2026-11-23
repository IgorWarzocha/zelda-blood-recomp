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
}
impl Budget {
    fn claim(&self, cells: usize, bytes: usize) -> bool {
        let Ok(previous) = self.bytes.fetch_update(Relaxed, Relaxed, |used| {
            used.checked_add(bytes).filter(|next| *next <= 1024 * 1024)
        }) else {
            return false;
        };
        let Ok(previous_cells) = self.cells.fetch_update(Relaxed, Relaxed, |used| {
            used.checked_add(cells).filter(|next| *next <= 8192)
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
}
impl Drop for Nomination {
    fn drop(&mut self) {
        self.budget
            .cells
            .fetch_sub(self.product.cells.len(), Relaxed);
        self.budget
            .bytes
            .fetch_sub(self.product.metadata_bytes(), Relaxed);
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct Registry {
    budget: Arc<Budget>,
    pending: BTreeMap<u64, Nomination>,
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
    pub fn retire(&mut self, generation: u64, list: &List) -> Option<Nomination> {
        let control = list.control?;
        let product = list.procedures.as_ref()?;
        if self
            .pending
            .get(&control)
            .is_some_and(|old| old.generation >= generation)
        {
            return None;
        }
        let retired = self.pending.remove(&control);
        if self
            .budget
            .claim(product.cells.len(), product.metadata_bytes())
        {
            self.budget.nominated.fetch_add(1, Relaxed);
            self.pending.insert(
                control,
                Nomination {
                    generation,
                    product: product.clone(),
                    budget: self.budget.clone(),
                },
            );
        } else {
            self.budget.declines.fetch_add(1, Relaxed);
        }
        retired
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
            previous: None,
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
        let candidate = self.pending.remove(&control).unwrap();
        if let Some(reason) = candidate.product.mismatch(&applied.product) {
            self.budget.misses[reason].fetch_add(1, Relaxed);
        } else {
            applied.retired = candidate.product.install(draft);
            applied.previous = Some(std::mem::replace(
                &mut applied.product,
                candidate.product.clone(),
            ));
            self.budget.lends.fetch_add(1, Relaxed);
            self.budget
                .lent_cells
                .fetch_add(candidate.product.cells.len() as u64, Relaxed);
        }
        applied.nomination = Some(candidate);
        applied
    }
}
impl std::fmt::Display for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let c = &self.budget;
        write!(
            f,
            "control_procedure_nominated={} control_procedure_lends={} control_procedure_cells_lent={} control_procedure_budget_declines={} control_procedure_device_misses={} control_procedure_length_misses={} control_procedure_shape_misses={} control_procedure_pending_cells={} control_procedure_peak_cells={} control_procedure_pending_metadata_bytes={} control_procedure_peak_metadata_bytes={} control_procedure_receipt_misses={} control_procedure_no_nominee={} control_procedure_recorded_cells={} control_procedure_without_control_cells={}",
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
            c.without_control_cells.load(Relaxed)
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
    previous: Option<Arc<Product>>,
    nomination: Option<Nomination>,
    retired: Vec<Cell>,
}
