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
    parts: SmallVec<[Part<'a>; 3]>,
    deferred: u128,
}

struct Part<'a> {
    mask: u128,
    bindings: &'a Bindings,
    version: &'a Arc<()>,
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
            self.parts.push(Part {
                mask,
                bindings,
                version: table.table(bindings),
            });
            if deferred {
                self.deferred |= mask;
            }
        }
    }

    /// Consume the original table owners in SDK slot order. The common
    /// single-owner case needs no owner search per word.
    pub(super) fn visit(
        &self,
        mut read: impl FnMut(usize, &Bindings, bool) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        match self.parts.as_slice() {
            [] => {}
            [part] => {
                let deferred = self.deferred != 0;
                let mut mask = part.mask;
                while mask != 0 {
                    let slot = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    read(slot, part.bindings, deferred)?;
                }
            }
            parts => {
                let mut mask = parts.iter().fold(0, |mask, p| mask | p.mask);
                while mask != 0 {
                    let slot = mask.trailing_zeros() as usize;
                    let bit = 1 << slot;
                    mask ^= bit;
                    let part = parts.iter().find(|p| p.mask & bit != 0).unwrap();
                    read(slot, part.bindings, self.deferred & bit != 0)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn same(&self, proof: &OwnerProof) -> bool {
        self.parts.len() == proof.len()
            && self
                .parts
                .iter()
                .zip(proof)
                .all(|(part, (old_mask, owner))| {
                    part.mask == *old_mask && Arc::as_ptr(part.version) == owner.as_ptr()
                })
    }

    pub(super) fn retain(&self) -> OwnerProof {
        self.parts
            .iter()
            .map(|part| (part.mask, Arc::downgrade(part.version)))
            .collect()
    }

    /// Retain new evidence only at a change. Missing deferred words always
    /// reopen capture, where the original read reports the first binding fault.
    pub(super) fn qualify(
        &self,
        prior: &mut Option<TableProof>,
        observe: impl FnOnce(&mut dyn FnMut(usize, Option<u64>)),
    ) -> bool {
        let old = prior
            .as_ref()
            .filter(|proof| self.same(&proof.parts))
            .map(|proof| proof.symbols.as_ref());
        let mut matched = 0;
        let mut replacement = None;
        if self.deferred != 0 {
            observe(&mut |slot, word| {
                if replacement.is_none()
                    && let Some(&(old_slot, old_word)) = old.and_then(|a| a.get(matched))
                    && slot == old_slot
                    && word == Some(old_word)
                {
                    matched += 1;
                    return;
                }
                let symbols = replacement.get_or_insert_with(|| {
                    old.map_or_else(Vec::new, |old| old[..matched].to_vec())
                });
                if let Some(word) = word {
                    symbols.push((slot, word));
                }
            });
        }
        if replacement.is_none() && old.is_some_and(|old| matched == old.len()) {
            return true;
        }
        let symbols =
            replacement.unwrap_or_else(|| old.map_or_else(Vec::new, |old| old[..matched].to_vec()));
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
