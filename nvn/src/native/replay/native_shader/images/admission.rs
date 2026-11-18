//! Repeated instructions share one complete candidate walk inside this build.
use super::*;
use std::collections::HashMap;

#[derive(Clone, Eq, Hash, PartialEq)]
struct Key {
    opcode: u32,
    storage: bool,
    dimension: u8,
    comparison: bool,
    access: u32,
    word: handles::Word,
}

impl Key {
    fn new(usage: &n::ImageUse, word: &handles::Word) -> Self {
        Self {
            opcode: usage.opcode,
            storage: usage.kind == n::ImageKind::Storage,
            dimension: usage.dimension,
            comparison: usage.comparison,
            access: usage.access,
            word: word.clone(),
        }
    }
}

#[derive(Default)]
pub(super) struct Receipt {
    groups: [u64; 4],
    pub(super) views: usize,
    pub(super) serials: usize,
}

impl Receipt {
    pub(super) fn admit(&mut self, group: usize) {
        self.groups[group / 64] |= 1 << (group % 64);
    }

    pub(super) fn apply(&self, plan: &mut Plan, instruction: u32) {
        for (word, &groups) in self.groups.iter().enumerate() {
            let mut remaining = groups;
            while remaining != 0 {
                let bit = remaining.trailing_zeros() as usize;
                plan.instruction(word * 64 + bit, instruction);
                remaining &= remaining - 1;
            }
        }
    }

    pub(super) fn diagnostic(
        &self,
        instruction: u32,
        word: &handles::Word,
    ) -> diagnostics::Admission {
        diagnostics::Admission {
            instruction,
            class: match word {
                handles::Word::Known(_) => "known",
                handles::Word::Finite(_) => "finite",
                handles::Word::Opaque => "opaque",
                handles::Word::Unavailable => "unavailable",
            },
            views: self.views,
            serials: self.serials,
        }
    }
}

#[derive(Default)]
pub(super) struct Repeated(HashMap<Key, Receipt>);

impl Repeated {
    pub(super) fn get(&self, usage: &n::ImageUse, word: &handles::Word) -> Option<&Receipt> {
        // An unregistered zero handle rereads mutable null-slot bytes. This
        // walk-local metadata receipt never replaces that live observation.
        if word.values().contains(&0) {
            return None;
        }
        self.0.get(&Key::new(usage, word))
    }

    pub(super) fn finish(&mut self, usage: &n::ImageUse, word: &handles::Word, receipt: Receipt) {
        if word.values().contains(&0) {
            return;
        }
        // Only complete successful walks are reusable. The owned directory and
        // serial definitions stay immutable through this replay loan. Existing
        // per-build mapping observations and closing generations remain intact.
        self.0.insert(Key::new(usage, word), receipt);
    }
}
