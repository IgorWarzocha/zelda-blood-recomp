//! Bind compiler-proven handle expressions to the unmodified queued launch.
use super::*;
use nvn::{TextureInput, TextureInputOrigin};
use std::collections::{BTreeMap, BTreeSet};
mod charge;
mod footprint;

const TIC_MASK: u32 = (1 << 20) - 1;
type BankWord = (u8, u32);

pub(super) struct Plan {
    fixed: BTreeMap<usize, BTreeSet<u32>>,
    whole: BTreeSet<usize>,
    picks: Vec<Pick>,
    dependencies: BTreeSet<BankWord>,
}

#[derive(PartialEq)]
struct Pick {
    groups: Vec<usize>,
    source: n::ImageHandleValue,
    word_offset: u32,
}

impl Plan {
    pub(super) fn deferred(&self, group: usize) -> Option<impl Fn(u32) -> bool + '_> {
        let fixed = self.fixed.get(&group);
        (!self.whole.contains(&group) && self.picks.iter().any(|pick| pick.groups.contains(&group)))
            .then_some(move |key| !fixed.is_some_and(|keys| keys.contains(&key)))
    }

    pub(super) fn fixed_keys(&self, group: usize) -> impl Iterator<Item = u32> + '_ {
        self.fixed.get(&group).into_iter().flatten().copied()
    }

    pub(super) fn compile(
        descriptors: &super::super::descriptors::Descriptors<CheckedView>,
        analysis: &n::Analysis,
        words: &[Option<u32>],
    ) -> Option<Self> {
        if analysis.images.len() != words.len() {
            return None;
        }
        let mut plan = Self {
            fixed: BTreeMap::new(),
            whole: BTreeSet::new(),
            picks: Vec::new(),
            dependencies: BTreeSet::new(),
        };
        for (index, group) in descriptors.images.iter().enumerate() {
            // Never narrow storage accesses: their read/write authority is a
            // separate fact from the sampled handle selected at this cut.
            if group.declaration.kind != n::ImageKind::Sampled {
                plan.whole.insert(index);
            }
        }
        for (usage, word) in analysis.images.iter().zip(words) {
            if usage.kind != n::ImageKind::Sampled {
                continue;
            }
            let groups: Vec<_> = descriptors
                .images
                .iter()
                .enumerate()
                .filter(|(_, g)| g.declaration.instructions.contains(&usage.instruction))
                .map(|(index, _)| index)
                .collect();
            if groups.is_empty() {
                continue;
            }
            if let Some(word) = word {
                for index in groups {
                    plan.fixed.entry(index).or_default().insert(word & TIC_MASK);
                }
                continue;
            }
            if let Some((source, word_offset, words)) = uniform_origin(*usage, analysis) {
                let pick = Pick {
                    groups,
                    source,
                    word_offset,
                };
                if !plan.picks.contains(&pick) {
                    plan.dependencies.extend(words);
                    plan.picks.push(pick);
                }
            } else {
                plan.whole.extend(groups);
            }
        }
        (!plan.picks.is_empty()).then_some(plan)
    }

    pub(super) fn realize(
        self: &Arc<Self>,
        descriptors: &super::super::descriptors::Descriptors<CheckedView>,
        material: &DescriptorMaterial,
    ) -> Option<Arc<Selector>> {
        let mut groups = Vec::with_capacity(descriptors.images.len());
        let mut fixed = Vec::new();
        let mut first = 0;
        for (index, group) in descriptors.images.iter().enumerate() {
            // Material::native emits these exact groups in row order before
            // the samplers. Borrow the original key-to-ordinal proof.
            let keys = group.elements.ordinal_keys();
            let end = first + keys.len();
            if self.whole.contains(&index) {
                fixed.extend(first..end);
            } else {
                if group.declaration.access & n::ACCESS_WRITE != 0 {
                    fixed.extend(
                        group
                            .elements
                            .values()
                            .enumerate()
                            .filter(|(_, (_, access))| access & n::ACCESS_WRITE != 0)
                            .map(|(i, _)| first + i),
                    );
                }
                if let Some(required) = self.fixed.get(&index) {
                    fixed.extend(
                        required
                            .iter()
                            .filter_map(|key| keys.binary_search(key).ok())
                            .map(|i| first + i),
                    );
                }
            }
            groups.push(GroupSlots { first, keys });
            first = end;
        }
        fixed.sort_unstable();
        fixed.dedup();
        if first == fixed.len() {
            return None;
        }
        Some(Arc::new(Selector {
            plan: self.clone(),
            material: material.identity(),
            groups,
            fixed,
        }))
    }
}

fn uniform_origin(
    usage: n::ImageUse,
    analysis: &n::Analysis,
) -> Option<(n::ImageHandleValue, u32, Vec<BankWord>)> {
    let (source, word_offset) = match usage.handle {
        n::ImageHandle::Constant { bank, byte } => (
            n::ImageHandleValue::Scalar(n::ScalarExpr::cbuf(bank, byte)?),
            0,
        ),
        n::ImageHandle::Register { .. } => {
            let mut facts = analysis
                .image_handle_sources
                .iter()
                .filter(|fact| fact.instruction == usage.instruction);
            let fact = facts.next()?;
            if facts.next().is_some() {
                return None;
            }
            (fact.value.clone(), fact.word_offset)
        }
    };
    let mut words = Vec::new();
    let mut visit = |bank, byte| words.push((bank, byte));
    let complete = match &source {
        n::ImageHandleValue::Scalar(expr) => expr.queued_words(&mut visit),
        n::ImageHandleValue::Loaded(root) => {
            if root.path.depth != 0
                || root.access != n::ACCESS_READ
                || !word_offset.is_multiple_of(4)
                || word_offset.checked_add(4)? > root.extent.bytes
            {
                return None;
            }
            visit(root.bank, root.byte);
            visit(root.bank, root.byte.checked_add(4)?);
            root.extent
                .displacement
                .as_ref()?
                .terms
                .iter()
                .all(|term| term.queued_words(&mut visit))
        }
    };
    complete.then_some((source, word_offset, words))
}

pub(super) struct Selector {
    plan: Arc<Plan>,
    material: usize,
    groups: Vec<GroupSlots>,
    fixed: Vec<usize>,
}

struct GroupSlots {
    first: usize,
    keys: Arc<[u32]>,
}

enum Input {
    Constant(u32),
    Queued(TextureInput),
}

struct BoundSelector {
    selector: Arc<Selector>,
    source: [u8; 32],
    words: BTreeMap<BankWord, Input>,
    spans: super::root_data::Spans,
}

impl Selector {
    pub(super) fn bind(
        self: &Arc<Self>,
        recipe: &Recipe,
        constants: &[n::ConstantBank; n::CBUF_COUNT],
        spans: super::root_data::Spans,
    ) -> Option<Arc<dyn nvn::TextureQualifier>> {
        let mut words = BTreeMap::new();
        for &(bank, byte) in &self.plan.dependencies {
            let slot = usize::from(bank);
            if !byte.is_multiple_of(4) {
                return None;
            }
            let input = if let Some(word) =
                recipe
                    .banks
                    .immutable_word(&recipe.source, recipe.driver_patch, bank, byte)
            {
                Input::Constant(word)
            } else if let Bank::Guest(range) = &recipe.banks.banks[slot] {
                let mapped = constants.get(slot)?;
                if mapped.address == 0
                    || mapped.flags & n::ACCESS_READ == 0
                    || byte.checked_add(4)? > mapped.bytes
                {
                    return None;
                }
                let at = mapped.address.checked_add(u64::from(byte))?;
                if !at.is_multiple_of(4) {
                    return None;
                }
                Input::Queued(TextureInput {
                    physical: at,
                    guest: range.address.checked_add(u64::from(byte))?,
                    origin: TextureInputOrigin::ConstantBank { bank, byte },
                })
            } else {
                // Includes GPU-patched indirect driver words.
                return None;
            };
            words.insert((bank, byte), input);
        }
        Some(Arc::new(BoundSelector {
            selector: self.clone(),
            source: recipe.source.identity(),
            words,
            spans,
        }))
    }
}

impl nvn::TextureQualifier for BoundSelector {
    fn material(&self) -> usize {
        self.selector.material
    }

    fn source(&self) -> &[u8; 32] {
        &self.source
    }

    fn project(&self, read: &mut dyn FnMut(TextureInput) -> Option<u32>) {
        for pick in &self.selector.plan.picks {
            let _ = self.word(pick, read);
        }
    }

    fn select(&self, read: &mut dyn FnMut(TextureInput) -> Option<u32>) -> Option<Vec<usize>> {
        let mut selected = self.selector.fixed.clone();
        for pick in &self.selector.plan.picks {
            let key = self.word(pick, read)? & TIC_MASK;
            let mut matched = false;
            for &index in &pick.groups {
                let group = &self.selector.groups[index];
                if let Ok(index) = group.keys.binary_search(&key) {
                    matched = true;
                    selected.push(group.first + index);
                }
            }
            if !matched {
                return None;
            }
        }
        selected.sort_unstable();
        selected.dedup();
        Some(selected)
    }
}

impl BoundSelector {
    fn word(&self, pick: &Pick, read: &mut dyn FnMut(TextureInput) -> Option<u32>) -> Option<u32> {
        let mut cbuf = |bank, byte| match self.words.get(&(bank, byte))? {
            Input::Constant(value) => Some(*value),
            Input::Queued(address) => read(*address),
        };
        match &pick.source {
            n::ImageHandleValue::Scalar(expr) => expr.eval_queued_uniform(&mut cbuf),
            n::ImageHandleValue::Loaded(root) => {
                let low = cbuf(root.bank, root.byte)?;
                let high = cbuf(root.bank, root.byte.checked_add(4)?)?;
                let pointer = u64::from(low) | (u64::from(high) << 32);
                let offset = root.extent.displacement.as_ref()?;
                let displacement = offset.terms.iter().try_fold(offset.constant, |sum, term| {
                    sum.checked_add(i64::from(term.eval_queued_uniform(&mut cbuf)?))
                })?;
                // Validate the entire load against the shader's admitted
                // directory, even when only one register supplies the handle.
                let guest = pointer.checked_add_signed(displacement)?;
                let spans = self.spans.get()?;
                let span = &spans[spans.partition_point(|s| s.guest <= guest).checked_sub(1)?];
                let delta = guest - span.guest;
                let bytes = u64::from(root.extent.bytes);
                if span.access & root.access != root.access
                    || delta.checked_add(bytes)? > span.bytes
                {
                    return None;
                }
                guest.checked_add(bytes)?;
                let base = span.physical.checked_add(delta)?;
                base.checked_add(bytes)?;
                if base == 0 || !base.is_multiple_of(4) {
                    return None;
                }
                let word = u64::from(pick.word_offset);
                read(TextureInput {
                    physical: base.checked_add(word)?,
                    guest: guest.checked_add(word)?,
                    origin: TextureInputOrigin::GlobalLoad {
                        instruction: root.instruction,
                        width: root.extent.bytes,
                        word_offset: pick.word_offset,
                    },
                })
            }
        }
    }
}
