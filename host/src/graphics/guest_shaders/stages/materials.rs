//! Exact material selections outlive the per-draw packet and its mutable roots.
use super::*;
use std::collections::VecDeque;

// Charge retained rows (including room for the lookup and native descriptor
// owners) rather than counting a singleton and a whole directory equally.
// A minimum charge bounds the key/index overhead for tiny or empty selections.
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
    rows: usize,
    referenced: bool,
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
    rows: usize,
    hits: u64,
    builds: u64,
    built_rows: u64,
    textured_hits: u64,
    textured_builds: u64,
    slot_receipts: u64,
    directory_receipts: u64,
    exact_hits: u64,
    directory_hits: u64,
}

impl Selections {
    pub fn select(
        &mut self,
        key: Key,
        build: impl FnOnce(
            &[Option<u32>],
        ) -> Result<(resident::Material, Vec<DescriptorWitness>), BootFault>,
    ) -> Result<Selected, BootFault> {
        if let Some(entry) = self.entries.get_mut(&key)
            && let Some(hit) = entry.material.with_mut(|material| material.clone())
        {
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
        let rows = rows.max(MIN_ROWS).saturating_add(key.words.len());
        if rows > ROW_BUDGET {
            // An oversized material still executes, without cache ownership.
            return Ok(selected);
        }
        let entry = Entry {
            material: DescriptorCached::new(selected.clone(), &*selected.witnesses),
            rows,
            referenced: true,
        };
        if let Some(revoked) = self.entries.get_mut(&key) {
            self.rows -= revoked.rows;
            *revoked = entry;
        } else {
            let key = Arc::new(key);
            self.entries.insert(key.clone(), entry);
            self.order.push_back(key);
        }
        self.rows += rows;
        while self.rows > ROW_BUDGET {
            let key = self.order.pop_front().expect("retained selection order");
            let entry = self
                .entries
                .get_mut(&key)
                .expect("retained selection index");
            if std::mem::take(&mut entry.referenced) && entry.material.with_mut(|_| ()).is_some() {
                self.order.push_back(key);
            } else {
                self.rows -= entry.rows;
                self.entries.remove(&key);
            }
        }
        Ok(selected)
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
