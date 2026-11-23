//! One shared bound covers dormant nominations in the book and every recorder.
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
    /// Only AddControlMemory's actual revoked range transfers candidates. A
    /// bare address lookup during draw capture can never recover an old owner.
    pub fn take(&mut self, start: u64, end: u64) -> Transfers {
        let mut selected = self.pending.split_off(&start);
        let mut later = selected.split_off(&end);
        self.pending.append(&mut later);
        Transfers(selected)
    }
}
impl std::fmt::Display for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let c = &self.budget;
        write!(
            f,
            "control_procedure_nominated={} control_procedure_lends={} control_procedure_cells_lent={} control_procedure_budget_declines={} control_procedure_device_misses={} control_procedure_length_misses={} control_procedure_shape_misses={} control_procedure_pending_cells={} control_procedure_peak_cells={} control_procedure_pending_metadata_bytes={} control_procedure_peak_metadata_bytes={}",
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
            c.peak_bytes.load(Relaxed)
        )
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct Transfers(BTreeMap<u64, Nomination>);
impl Transfers {
    /// Executes outside the registry lock while this recorder still owns the
    /// current Draft. Replacing optional cells can release physical cache data.
    pub fn prepare(
        &mut self,
        control: Option<u64>,
        device: &DeviceRef,
        draft: &mut Draft,
    ) -> Option<Arc<Product>> {
        let control = control?;
        if let Some(candidate) = self.0.remove(&control) {
            if let Some(reason) = candidate.product.mismatch(device, draft) {
                candidate.budget.misses[reason].fetch_add(1, Relaxed);
            } else {
                candidate.product.install(draft);
                candidate.budget.lends.fetch_add(1, Relaxed);
                candidate
                    .budget
                    .lent_cells
                    .fetch_add(candidate.product.cells.len() as u64, Relaxed);
                return Some(candidate.product.clone());
            }
        }
        Product::capture(device, draft)
    }
}
