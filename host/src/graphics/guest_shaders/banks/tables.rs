//! The exact COW tables and overlay bits selected by a compiled bank write.
//! A deferred slot also depends on the word observed by this submission.
use super::*;
use smallvec::SmallVec;
use std::sync::Weak;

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

    fn table(self, bindings: &Bindings) -> &Arc<()> {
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
    parts: SmallVec<[(u128, &'a Arc<()>); 3]>,
    deferred: bool,
}

impl<'a> TableSources<'a> {
    pub fn push(
        &mut self,
        table: BindingTable,
        mask: u128,
        bindings: &'a Bindings,
        deferred: bool,
    ) {
        if mask != 0 {
            self.parts.push((mask, table.table(bindings)));
            self.deferred |= deferred;
        }
    }

    pub(super) fn active(&self) -> u128 {
        self.parts.iter().fold(0, |mask, (part, _)| mask | part)
    }

    pub(super) fn same(&self, proof: &OwnerProof) -> bool {
        self.parts.len() == proof.len()
            && self
                .parts
                .iter()
                .zip(proof)
                .all(|((mask, table), (old_mask, owner))| {
                    mask == old_mask && Arc::as_ptr(table) == owner.as_ptr()
                })
    }

    pub(super) fn retain(&self) -> OwnerProof {
        self.parts
            .iter()
            .map(|(mask, table)| (*mask, Arc::downgrade(table)))
            .collect()
    }

    /// Retain new evidence only at a change. Missing deferred words always
    /// reopen capture, where the original read reports the first binding fault.
    pub(super) fn qualify(
        &self,
        prior: &mut Option<TableProof>,
        mut observe: impl FnMut(&mut dyn FnMut(usize, Option<u64>)),
    ) -> bool {
        if let Some(proof) = prior
            && self.same(&proof.parts)
        {
            let mut next = proof.symbols.iter();
            let mut same = true;
            if self.deferred {
                observe(&mut |slot, word| {
                    same &= next.next().is_some_and(|&(old_slot, old_word)| {
                        slot == old_slot && word == Some(old_word)
                    });
                });
            }
            if same && next.next().is_none() {
                return true;
            }
        }
        let mut symbols = Vec::new();
        if self.deferred {
            observe(&mut |slot, word| {
                if let Some(word) = word {
                    symbols.push((slot, word));
                }
            });
        }
        *prior = Some(TableProof {
            parts: self.retain(),
            symbols: symbols.into_boxed_slice(),
        });
        false
    }
}

pub(super) struct TableProof {
    parts: OwnerProof,
    symbols: Box<[(usize, u64)]>,
}

pub(super) type OwnerProof = SmallVec<[(u128, Weak<()>); 3]>;
