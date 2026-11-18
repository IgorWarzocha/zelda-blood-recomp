//! Exact immutable seed membership, never a cached pointer-read verdict.
use super::*;
mod statistics;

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

pub(super) struct Seeds(HashMap<Key, Option<NativeRoot>>);

impl Seeds {
    pub(super) fn new(roots: &[NativeRoot], deferred: &[usize]) -> Option<Self> {
        let mut seeds: HashMap<Key, Option<NativeRoot>> = HashMap::new();
        for &index in deferred {
            let root = &roots[index];
            let origin = root.deferred.as_ref().expect("captured deferred root");
            if source_bank(root.stage, origin.bank) {
                seeds.entry(Key::new(root, origin)).or_insert(None);
            }
        }
        let requested = seeds.len();
        if requested == 0 {
            statistics::record(roots.len(), deferred.len(), 0, 0);
            return None;
        }
        let mut retained = 0;
        for root in roots {
            let Some(proof) = &root.proof else { continue };
            if proof.origin.path.depth == 0
                && source_bank(root.stage, proof.origin.bank)
                && let Some(seed) = seeds.get_mut(&Key::new(root, &proof.origin))
                && seed.is_none()
            {
                // Only deferred consumers request closure seeds. Keep the
                // first original match and its complete queued proof; neither
                // later roots nor live memory may replace that observation.
                *seed = Some(root.clone());
                retained += 1;
            }
        }
        statistics::record(roots.len(), deferred.len(), requested, retained);
        (retained != 0).then_some(Self(seeds))
    }

    pub(super) fn get(&self, root: &NativeRoot, origin: &n::GlobalRoot) -> Option<&NativeRoot> {
        self.0.get(&Key::new(root, origin)).and_then(Option::as_ref)
    }
}

fn source_bank(stage: usize, bank: u8) -> bool {
    matches!(bank, 0 | 1 | 17) && (bank != 17 || stage != 2)
}
