//! The exact COW tables and overlay bits selected by a compiled bank write.
//! A deferred slot also depends on the word observed by this submission.
use super::*;
use smallvec::SmallVec;
use std::collections::BTreeMap;

pub(in crate::graphics) trait DeferredHandles {
    fn visit_deferred(
        &self,
        table: BindingTable,
        mask: u128,
        values: &BTreeMap<u64, u64>,
        visit: &mut dyn FnMut(usize, Option<u64>),
    );

    fn resolve_handle(
        &self,
        table: BindingTable,
        slot: usize,
        values: &BTreeMap<u64, u64>,
    ) -> Result<Option<u64>, BootFault>;
}

#[derive(Clone, Copy)]
pub(in crate::graphics) enum BindingTable {
    Uniform,
    Storage,
    Texture,
    Sampler,
    Image,
    Root(usize),
}

impl BindingTable {
    pub fn mask(self, words: &[u64; 14]) -> u128 {
        match self {
            Self::Uniform => u128::from(words[0] >> 1),
            Self::Storage => u128::from(words[0] >> 19),
            Self::Image => u128::from(words[1]),
            Self::Texture => u128::from(words[2]) | u128::from(words[3]) << 64,
            Self::Sampler => u128::from(words[4]) | u128::from(words[5]) << 64,
            Self::Root(bank) => u128::from(words[6 + bank]),
        }
    }

    fn version(self, bindings: &Bindings) -> u64 {
        match self {
            Self::Uniform => bindings.ubo.version(),
            Self::Storage => bindings.ssbo.version(),
            Self::Texture => bindings.textures.version(),
            Self::Sampler => bindings.samplers.version(),
            Self::Image => bindings.images.version(),
            Self::Root(bank) => bindings.roots[bank].version(),
        }
    }
}

#[derive(Default)]
pub(in crate::graphics) struct TableSources<'a> {
    parts: SmallVec<[Part<'a>; 3]>,
    deferred: u128,
    values: Option<&'a BTreeMap<u64, u64>>,
}

struct Part<'a> {
    mask: u128,
    bindings: &'a Bindings,
    version: u64,
    deferred: Option<&'a dyn DeferredHandles>,
}

impl<'a> TableSources<'a> {
    pub fn with_values(values: &'a BTreeMap<u64, u64>) -> Self {
        Self {
            parts: SmallVec::new(),
            deferred: 0,
            values: Some(values),
        }
    }

    #[inline]
    pub fn push(
        &mut self,
        table: BindingTable,
        mask: u128,
        bindings: &'a Bindings,
        deferred: Option<&'a dyn DeferredHandles>,
    ) {
        if mask != 0 {
            if deferred.is_some() {
                self.deferred |= mask;
            }
            self.parts.push(Part {
                mask,
                bindings,
                version: table.version(bindings),
                deferred,
            });
        }
    }

    pub(super) fn values(&self) -> Option<&'a BTreeMap<u64, u64>> {
        self.values
    }

    pub(super) fn bindings_for(&self, slot: usize) -> &'a Bindings {
        match self.parts.as_slice() {
            [part] => part.bindings,
            parts => {
                let bit = 1u128 << slot;
                parts.iter().find(|p| p.mask & bit != 0).unwrap().bindings
            }
        }
    }

    /// Consume the original table owners in SDK slot order. The common
    /// single-owner case needs no owner search per word.
    pub(super) fn visit(
        &self,
        mut read: impl FnMut(usize, &Bindings, Option<&dyn DeferredHandles>) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        match self.parts.as_slice() {
            [] => {}
            [part] => {
                let mut mask = part.mask;
                while mask != 0 {
                    let slot = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    read(slot, part.bindings, part.deferred)?;
                }
            }
            parts => {
                let mut mask = parts.iter().fold(0, |mask, p| mask | p.mask);
                while mask != 0 {
                    let slot = mask.trailing_zeros() as usize;
                    let bit = 1 << slot;
                    mask ^= bit;
                    let part = parts.iter().find(|p| p.mask & bit != 0).unwrap();
                    read(slot, part.bindings, part.deferred)?;
                }
            }
        }
        Ok(())
    }

    #[inline]
    pub(super) fn same(&self, proof: &OwnerProof) -> bool {
        self.parts.len() == proof.len()
            && self
                .parts
                .iter()
                .zip(proof)
                .all(|(part, &(old_mask, old_version))| {
                    part.mask == old_mask && part.version == old_version
                })
    }

    pub(super) fn retain(&self) -> OwnerProof {
        self.parts
            .iter()
            .map(|part| (part.mask, part.version))
            .collect()
    }

    pub(super) fn retain_into(&self, out: &mut OwnerProof) {
        out.clear();
        out.extend(self.parts.iter().map(|part| (part.mask, part.version)));
    }

    /// Retain new evidence only at a change. Missing deferred words always
    /// reopen capture, where the original read reports the first binding fault.
    pub(super) fn qualify(&self, table: BindingTable, prior: &mut Option<TableProof>) -> bool {
        if let Some(proof) = prior.as_mut() {
            let same_parts = self.same(&proof.parts);
            let mut matched = 0usize;
            let mut diverged = !same_parts;
            if self.deferred != 0
                && let Some(values) = self.values
            {
                if diverged {
                    proof.symbols.clear();
                }
                let mut observe = |slot: usize, word: Option<u64>| {
                    if !diverged
                        && let Some(&(old_slot, old_word)) = proof.symbols.get(matched)
                        && slot == old_slot
                        && word == Some(old_word)
                    {
                        matched += 1;
                        return;
                    }
                    if !diverged {
                        diverged = true;
                        proof.symbols.truncate(matched);
                    }
                    if let Some(word) = word {
                        proof.symbols.push((slot, word));
                    }
                };
                for part in &self.parts {
                    if let Some(deferred) = part.deferred {
                        deferred.visit_deferred(table, part.mask, values, &mut observe);
                    }
                }
            } else if diverged {
                proof.symbols.clear();
            }
            if !diverged && matched == proof.symbols.len() {
                return true;
            }
            if !diverged {
                proof.symbols.truncate(matched);
            }
            if !same_parts {
                proof.parts.clear();
                proof
                    .parts
                    .extend(self.parts.iter().map(|part| (part.mask, part.version)));
            }
            return false;
        }
        let mut symbols: SmallVec<[(usize, u64); 16]> = SmallVec::new();
        if self.deferred != 0
            && let Some(values) = self.values
        {
            let mut observe = |slot: usize, word: Option<u64>| {
                if let Some(word) = word {
                    symbols.push((slot, word));
                }
            };
            for part in &self.parts {
                if let Some(deferred) = part.deferred {
                    deferred.visit_deferred(table, part.mask, values, &mut observe);
                }
            }
        }
        *prior = Some(TableProof {
            parts: self.retain(),
            symbols,
        });
        false
    }
}

pub(super) struct TableProof {
    parts: OwnerProof,
    symbols: SmallVec<[(usize, u64); 16]>,
}

impl TableProof {
    #[inline]
    pub(super) fn symbols(&self) -> &[(usize, u64)] {
        &self.symbols
    }
}

pub(super) type OwnerProof = SmallVec<[(u128, u64); 3]>;
