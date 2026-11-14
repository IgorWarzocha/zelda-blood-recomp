//! Exact immutable seed membership, never a cached pointer-read verdict.
use super::*;

#[derive(Hash, Eq, PartialEq)]
struct Key {
    program: u64,
    stage: usize,
    cursor: usize,
    instruction: u32,
    bank: u8,
    byte: u32,
    offsets: [i32; n::MAX_POINTER_DEPTH],
}

impl Key {
    fn new(root: &NativeRoot, origin: &n::GlobalRoot) -> Self {
        Self {
            program: root.program,
            stage: root.stage,
            cursor: root.cursor,
            instruction: origin.instruction,
            bank: origin.bank,
            byte: origin.byte,
            offsets: origin.path.offsets,
        }
    }
}

pub(super) struct Seeds(HashMap<Key, NativeRoot>);

impl Seeds {
    pub(super) fn new(roots: &[NativeRoot]) -> Self {
        let mut seeds = HashMap::new();
        for root in roots {
            let Some(proof) = &root.proof else { continue };
            if proof.origin.path.depth == 0
                && matches!(proof.origin.bank, 0 | 1 | 17)
                && (proof.origin.bank != 17 || root.stage != 2)
            {
                // The former ordered search selected the first matching seed.
                // Retain that exact root, including its geometry and pool proof.
                seeds
                    .entry(Key::new(root, &proof.origin))
                    .or_insert_with(|| root.clone());
            }
        }
        Self(seeds)
    }

    pub(super) fn get(&self, root: &NativeRoot, origin: &n::GlobalRoot) -> Option<&NativeRoot> {
        self.0.get(&Key::new(root, origin))
    }
}
