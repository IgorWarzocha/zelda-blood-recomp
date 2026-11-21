//! Shared catalogue rows have one allocation owner, however many selections use them.
use super::{CheckedView, Descriptors, MIN_ROWS};
use crate::graphics::guest_shaders::descriptors::CatalogueRows;
use std::{collections::HashMap, sync::Arc};

pub(super) struct Charge {
    private: usize,
    // Keep the identity alive even if DescriptorCached revokes its material.
    catalogues: Vec<(Arc<CatalogueRows<CheckedView>>, usize)>,
}

impl Charge {
    pub(super) fn new(descriptors: &Descriptors<CheckedView>, words: usize) -> Self {
        let mut private = words;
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
                private = private.saturating_add(1 + group.declaration.instructions.len());
            } else {
                private = private.saturating_add(group.elements.len());
            }
        }
        // Native material samplers still expand to individual descriptor records.
        private = private.saturating_add(
            descriptors
                .samplers
                .as_ref()
                .map_or(0, |(_, rows)| rows.entries.len()),
        );
        Self {
            private: private.max(MIN_ROWS),
            catalogues,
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
    catalogues: HashMap<usize, usize>,
}

impl Retention {
    pub(super) fn rows(&self) -> usize {
        self.rows
    }

    pub(super) fn retain(&mut self, charge: &Charge) {
        self.rows += charge.private;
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
