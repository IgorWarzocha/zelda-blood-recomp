//! Exact material selections outlive the per-draw packet and its mutable roots.
use super::*;
use std::collections::VecDeque;

mod diagnostics;
mod footprint;
mod history;
mod retention;
use retention::{Charge, Retention};

// Charge private rows per material and common catalogue ownership once.
// Directory uploads have their own byte budget; this bounds retained selections.
const ROW_BUDGET: usize = 131_072;
const MIN_ROWS: usize = 32;

#[derive(Eq, Hash, PartialEq)]
pub(super) struct Key {
    pub source: [u8; 32],
    pub directories: [u64; 2],
    pub words: Vec<Option<u32>>,
    pub null_descriptor: bool,
}

struct Entry {
    material: DescriptorCached<Selected>,
    charge: Charge,
    referenced: bool,
    exact: bool,
}

#[derive(Clone)]
pub(super) struct Selected {
    pub material: Arc<resident::Material>,
    pub witnesses: Arc<[DescriptorWitness]>,
    exact: bool,
}

#[derive(Default)]
pub(super) struct Selections {
    entries: HashMap<Arc<Key>, Entry>,
    order: VecDeque<Arc<Key>>,
    retained: Retention,
    hits: u64,
    builds: u64,
    built_rows: u64,
    textured_hits: u64,
    textured_builds: u64,
    slot_receipts: u64,
    directory_receipts: u64,
    exact_hits: u64,
    directory_hits: u64,
    retention_totals: diagnostics::RetentionTotals,
    history: history::History,
    attempts: u64,
}

impl Selections {
    pub fn select(
        &mut self,
        key: Key,
        scope: &DescriptorScope,
        build: impl FnOnce(
            &[Option<u32>],
        ) -> Result<(resident::Material, Vec<DescriptorWitness>), BootFault>,
    ) -> Result<Selected, BootFault> {
        self.attempts += 1;
        let hit = match self.entries.get_mut(&key) {
            Some(entry) => {
                let hit = entry
                    .material
                    .with_scope(scope, |material| material.clone());
                if hit.is_none() {
                    if entry.exact {
                        self.retention_totals.slot_revoked += 1;
                    } else {
                        self.retention_totals.directory_revoked += 1;
                    }
                }
                hit.map(|hit| (entry, hit))
            }
            None => {
                self.retention_totals.key_misses += 1;
                self.history.missing(&key, self.attempts);
                None
            }
        };
        if let Some((entry, hit)) = hit {
            entry.referenced = true;
            self.hits += 1;
            if !hit.witnesses.is_empty() {
                self.exact_hits += u64::from(hit.exact);
                self.directory_hits += u64::from(!hit.exact);
            }
            if !key.words.is_empty() {
                self.textured_hits += 1;
                if self.textured_hits.is_power_of_two() {
                    eprintln!(
                        "nvn: textured material selections reused={} built={}",
                        self.textured_hits, self.textured_builds
                    );
                }
            }
            return Ok(hit);
        }
        let (material, witnesses) = build(&key.words)?;
        let exact = witnesses.iter().all(|witness| {
            matches!(
                witness.identity(),
                crate::graphics::guest_memory::DescriptorIdentity::Slot { .. }
            )
        });
        if exact {
            self.slot_receipts += witnesses.len() as u64;
        } else {
            self.directory_receipts += witnesses.len() as u64;
        }
        let material = Arc::new(material);
        let descriptors = &material.descriptors;
        let rows = descriptors
            .images
            .iter()
            .map(|g| g.elements.len())
            .sum::<usize>()
            + descriptors
                .samplers
                .as_ref()
                .map_or(0, |(_, rows)| rows.entries.len());
        self.builds += 1;
        self.built_rows += rows as u64;
        self.textured_builds += u64::from(!key.words.is_empty());
        let selected = Selected {
            material,
            witnesses: witnesses.into(),
            exact,
        };
        let charge = Charge::new(&selected.material.descriptors, key.words.len());
        if charge.standalone() > ROW_BUDGET {
            // An oversized material still executes, without cache ownership.
            self.retention_totals.oversized += 1;
            return Ok(selected);
        }
        let entry = Entry {
            material: DescriptorCached::new(selected.clone(), &*selected.witnesses, scope),
            charge,
            referenced: true,
            exact,
        };
        if let Some(revoked) = self.entries.get_mut(&key) {
            self.retained.release(&revoked.charge);
            self.retained.retain(&entry.charge);
            *revoked = entry;
        } else {
            self.retained.retain(&entry.charge);
            let key = Arc::new(key);
            self.entries.insert(key.clone(), entry);
            self.order.push_back(key);
        }
        while self.retained.rows() > ROW_BUDGET {
            let key = self.order.pop_front().expect("retained selection order");
            let entry = self
                .entries
                .get_mut(&key)
                .expect("retained selection index");
            if std::mem::take(&mut entry.referenced)
                && entry.material.with_scope(scope, |_| ()).is_some()
            {
                self.order.push_back(key);
            } else {
                self.retained.release(&entry.charge);
                self.entries.remove(&key);
                self.history.evicted(key, self.attempts);
                self.retention_totals.evictions += 1;
            }
        }
        Ok(selected)
    }

    pub fn retention_totals(&mut self) -> diagnostics::Snapshot<'_> {
        let footprint = self.measure();
        diagnostics::Snapshot {
            totals: &self.retention_totals,
            entries: self.entries.len(),
            rows: self.retained.rows(),
            breakdown: self.retained.breakdown(),
            history: &self.history,
            footprint,
        }
    }

    pub fn totals(&self) -> (u64, u64, u64) {
        (self.hits, self.builds, self.built_rows)
    }

    pub fn receipt_totals(&self) -> (u64, u64, u64, u64) {
        (
            self.slot_receipts,
            self.directory_receipts,
            self.exact_hits,
            self.directory_hits,
        )
    }
}
