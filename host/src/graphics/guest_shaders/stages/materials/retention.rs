//! Shared catalogue rows have one allocation owner, however many selections use them.
use super::{CheckedView, Descriptors, MIN_ROWS};
use crate::graphics::guest_shaders::descriptors::CatalogueRows;
use std::{collections::HashMap, sync::Arc};

pub(super) struct Charge {
    private: usize,
    parts: [usize; 5],
    // Keep the identity alive even if DescriptorCached revokes its material.
    catalogues: Vec<(Arc<CatalogueRows<CheckedView>>, usize)>,
}

impl Charge {
    pub(super) fn new(descriptors: &Descriptors<CheckedView>, words: usize) -> Self {
        let mut parts = [words, 0, 0, 0, 0];
        let mut catalogues = Vec::new();
        for group in &descriptors.images {
            if let Some(owner) = group.elements.catalogue_owner() {
                if !catalogues
                    .iter()
                    .any(|(current, _)| Arc::ptr_eq(current, owner))
                {
                    catalogues.push((owner.clone(), group.elements.len()));
                }
                // Each binding retains a declaration, selector and native group.
                parts[2] += 1 + group.declaration.instructions.len();
            } else {
                parts[1] += group.elements.len();
            }
        }
        // Native material samplers still expand to individual descriptor records.
        parts[3] = descriptors
            .samplers
            .as_ref()
            .map_or(0, |(_, rows)| rows.entries.len());
        let private = parts.iter().sum::<usize>();
        parts[4] = MIN_ROWS.saturating_sub(private);
        Self {
            private: private.max(MIN_ROWS),
            parts,
            catalogues,
        }
    }

    pub(super) fn measure(&self, out: &mut crate::graphics::guest_shaders::footprint::Footprint) {
        out.private += self.catalogues.capacity()
            * std::mem::size_of::<(Arc<CatalogueRows<CheckedView>>, usize)>();
        for (owner, _) in &self.catalogues {
            owner.measure(out);
        }
    }

    pub(super) fn standalone(&self) -> usize {
        self.catalogues
            .iter()
            .fold(self.private, |n, (_, rows)| n.saturating_add(*rows))
    }
}

#[derive(Default)]
pub(super) struct Retention {
    rows: usize,
    parts: [usize; 5],
    catalogues: HashMap<usize, usize>,
}

impl Retention {
    pub(super) fn rows(&self) -> usize {
        self.rows
    }

    pub(super) fn breakdown(&self) -> [usize; 7] {
        let [words, direct, declarations, samplers, floor] = self.parts;
        [
            words,
            direct,
            declarations,
            samplers,
            floor,
            self.rows - self.parts.iter().sum::<usize>(),
            self.catalogues.len(),
        ]
    }

    pub(super) fn retain(&mut self, charge: &Charge) {
        self.rows += charge.private;
        for (total, value) in self.parts.iter_mut().zip(charge.parts) {
            *total += value;
        }
        for (owner, rows) in &charge.catalogues {
            let references = self
                .catalogues
                .entry(Arc::as_ptr(owner) as usize)
                .or_default();
            if *references == 0 {
                self.rows += rows;
            }
            *references += 1;
        }
    }

    pub(super) fn release(&mut self, charge: &Charge) {
        self.rows -= charge.private;
        for (total, value) in self.parts.iter_mut().zip(charge.parts) {
            *total -= value;
        }
        for (owner, rows) in &charge.catalogues {
            let key = Arc::as_ptr(owner) as usize;
            let references = self
                .catalogues
                .get_mut(&key)
                .expect("retained catalogue charge");
            *references -= 1;
            if *references == 0 {
                self.rows -= rows;
                self.catalogues.remove(&key);
            }
        }
    }
}
