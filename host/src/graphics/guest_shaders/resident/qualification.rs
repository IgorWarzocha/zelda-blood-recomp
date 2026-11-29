//! Bind compiler-proven handle expressions to the unmodified queued launch.
use super::*;
use nvn::{
    TextureInput, TextureInputOrigin,
    metadata::{arc, tree},
};
use std::collections::{BTreeMap, BTreeSet};
mod program {
    //! Descriptor-use expressions and dependencies belong to the source, not selected TIC values.
    use super::*;

    type Origin = (n::ImageHandleValue, Box<[BankWord]>);
    pub(in crate::graphics::guest_shaders) struct Program {
        images: Box<[n::ImageUse]>,
        origins: Box<[Option<Origin>]>,
    }

    impl Program {
        pub(in crate::graphics::guest_shaders) fn new(analysis: &n::Analysis) -> Self {
            let origins = analysis
                .images
                .iter()
                .map(|usage| {
                    uniform_origin(*usage, analysis)
                        .map(|(value, words)| (value, words.into_boxed_slice()))
                })
                .collect();
            Self {
                images: analysis.images.clone().into_boxed_slice(),
                origins,
            }
        }

        pub(in crate::graphics::guest_shaders::resident) fn bind(
            &self,
            descriptors: &super::super::super::descriptors::Descriptors<CheckedView>,
            words: &[Option<u32>],
        ) -> Option<Plan> {
            if self.images.len() != words.len() {
                return None;
            }
            let mut plan = Plan {
                fixed: BTreeMap::new(),
                whole: BTreeSet::new(),
                picks: Vec::new(),
                dependencies: BTreeSet::new(),
            };
            for (index, group) in descriptors.images.iter().enumerate() {
                if group.declaration.kind != n::ImageKind::Sampled {
                    plan.whole.insert(index);
                }
            }
            for ((usage, word), origin) in self.images.iter().zip(words).zip(self.origins.iter()) {
                if usage.kind != n::ImageKind::Sampled {
                    continue;
                }
                let groups: Vec<_> = descriptors
                    .images
                    .iter()
                    .enumerate()
                    .filter(|(_, group)| {
                        group.declaration.instructions.contains(&usage.instruction)
                    })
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
                if let Some((source, words)) = origin {
                    let pick = Pick {
                        groups,
                        source: source.clone(),
                    };
                    if !plan.picks.contains(&pick) {
                        plan.dependencies.extend(words.iter().copied());
                        plan.picks.push(pick);
                    }
                } else {
                    plan.whole.extend(groups);
                }
            }
            (!plan.picks.is_empty()).then_some(plan)
        }

        pub(in crate::graphics::guest_shaders) fn retained_bytes(&self) -> usize {
            std::mem::size_of_val(self)
                + std::mem::size_of_val(self.images.as_ref())
                + std::mem::size_of_val(self.origins.as_ref())
                + self
                    .origins
                    .iter()
                    .flatten()
                    .map(|(_, words)| std::mem::size_of_val(words.as_ref()))
                    .sum::<usize>()
        }
    }
}
pub(in crate::graphics::guest_shaders) use program::Program;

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
}

impl Plan {
    pub(super) fn deferred(&self, group: usize) -> Option<impl Fn(u32) -> bool + Copy + '_> {
        let fixed = self.fixed.get(&group);
        (!self.whole.contains(&group) && self.picks.iter().any(|pick| pick.groups.contains(&group)))
            .then_some(move |key| !fixed.is_some_and(|keys| keys.contains(&key)))
    }

    pub(super) fn fixed_keys(&self, group: usize) -> impl Iterator<Item = u32> + '_ {
        self.fixed.get(&group).into_iter().flatten().copied()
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
) -> Option<(n::ImageHandleValue, Vec<BankWord>)> {
    let source = match usage.handle {
        n::ImageHandle::Constant { bank, byte } => {
            n::ImageHandleValue::Scalar(n::ScalarExpr::cbuf(bank, byte)?)
        }
        n::ImageHandle::Register { .. } => {
            let mut facts = analysis
                .image_handle_sources
                .iter()
                .filter(|fact| fact.instruction == usage.instruction);
            let fact = facts.next()?;
            if facts.next().is_some() {
                return None;
            }
            fact.value.clone()
        }
    };
    let mut words = Vec::new();
    let mut visit = |bank, byte| words.push((bank, byte));
    let complete = match &source {
        n::ImageHandleValue::Scalar(expr) => expr.queued_words(&mut visit),
        n::ImageHandleValue::Loaded(loads) => {
            let mut complete = !loads.is_empty();
            for load in loads.iter() {
                let root = &load.root;
                if root.path.depth != 0
                    || root.access != n::ACCESS_READ
                    || !load.word_offset.is_multiple_of(4)
                    || load.word_offset.checked_add(4)? > root.extent.bytes
                {
                    return None;
                }
                visit(root.bank, root.byte);
                visit(root.bank, root.byte.checked_add(4)?);
                complete &= root
                    .extent
                    .displacement
                    .as_ref()?
                    .terms
                    .iter()
                    .all(|term| term.queued_words(&mut visit));
            }
            complete
        }
    };
    complete.then_some((source, words))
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
    // Sorted by `BankWord` (from `BTreeSet<BankWord>`), L1-resident flat array.
    words: Box<[(BankWord, Input)]>,
    page_table: Arc<nvn::PageTable>,
}

impl Selector {
    pub(super) fn bank_mask(&self) -> u32 {
        self.plan
            .dependencies
            .iter()
            .fold(0, |mask, &(bank, _)| mask | (1 << bank))
    }

    pub(super) fn bind(
        self: &Arc<Self>,
        recipe: &PacketInputs<'_>,
        constants: &[n::ConstantBank; n::CBUF_COUNT],
        page_table: Arc<nvn::PageTable>,
    ) -> Option<Arc<dyn nvn::TextureQualifier>> {
        let mut words = Vec::with_capacity(self.plan.dependencies.len());
        for &(bank, byte) in &self.plan.dependencies {
            let slot = usize::from(bank);
            if !byte.is_multiple_of(4) {
                return None;
            }
            let input = if let Some(word) = recipe.operands.banks.immutable_word(
                &recipe.source,
                recipe.driver_patch,
                bank,
                byte,
            ) {
                Input::Constant(word)
            } else if let Bank::Guest(range) = &recipe.operands.banks.banks[slot] {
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
            words.push(((bank, byte), input));
        }
        Some(Arc::new(BoundSelector {
            selector: self.clone(),
            source: recipe.source.identity(),
            words: words.into_boxed_slice(),
            page_table,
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
            let _ = self.visit(&pick.source, read, |_| {});
        }
    }

    fn select(&self, read: &mut dyn FnMut(TextureInput) -> Option<u32>) -> Option<Vec<usize>> {
        let mut selected = self.selector.fixed.clone();
        for pick in &self.selector.plan.picks {
            // Native sampling resolves the masked handle only through these
            // groups' directories, built from the same material keys. A proven
            // handle absent from every group binds no row and faults in the
            // shader: an exact empty choice, not the material's whole footprint.
            self.visit(&pick.source, read, |word| {
                let key = word & TIC_MASK;
                for &index in &pick.groups {
                    let group = &self.selector.groups[index];
                    if let Ok(index) = group.keys.binary_search(&key) {
                        selected.push(group.first + index);
                    }
                }
            })?;
        }
        selected.sort_unstable();
        selected.dedup();
        Some(selected)
    }
}

impl BoundSelector {
    #[inline]
    fn lookup_word(&self, key: BankWord) -> Option<&Input> {
        if self.words.len() <= 8 {
            self.words
                .iter()
                .find(|&&(k, _)| k == key)
                .map(|(_, input)| input)
        } else {
            self.words
                .binary_search_by_key(&key, |&(k, _)| k)
                .ok()
                .map(|idx| &self.words[idx].1)
        }
    }

    fn visit(
        &self,
        source: &n::ImageHandleValue,
        read: &mut dyn FnMut(TextureInput) -> Option<u32>,
        mut accept: impl FnMut(u32),
    ) -> Option<()> {
        let cbuf = |bank, byte, read: &mut dyn FnMut(TextureInput) -> Option<u32>| match self
            .lookup_word((bank, byte))?
        {
            Input::Constant(value) => Some(*value),
            Input::Queued(address) => read(*address),
        };
        match source {
            n::ImageHandleValue::Scalar(expr) => {
                accept(expr.eval_queued_uniform(&mut |bank, byte| cbuf(bank, byte, read))?);
            }
            n::ImageHandleValue::Loaded(loads) => {
                for load in loads.iter() {
                    let mut cbuf = |bank, byte| cbuf(bank, byte, read);
                    let root = &load.root;
                    let low = cbuf(root.bank, root.byte)?;
                    let high = cbuf(root.bank, root.byte.checked_add(4)?)?;
                    let pointer = u64::from(low) | (u64::from(high) << 32);
                    let offset = root.extent.displacement.as_ref()?;
                    let displacement = offset.evaluate_with(|term| {
                        let value = term.eval_queued_uniform(&mut cbuf)?;
                        Some((value, value))
                    })?;
                    // Validate the entire load against the device page table,
                    // even when only one register supplies the handle. Every
                    // may-producer must resolve: no word read through an
                    // unmapped candidate is proven absent from the keys.
                    let guest = pointer.checked_add_signed(displacement.min)?;
                    let bytes = u64::from(root.extent.bytes);
                    let base = self.page_table.translate_host(guest, bytes, root.access)?;
                    base.checked_add(bytes)?;
                    if base == 0 || !base.is_multiple_of(4) {
                        return None;
                    }
                    let word = u64::from(load.word_offset);
                    accept(read(TextureInput {
                        physical: base.checked_add(word)?,
                        guest: guest.checked_add(word)?,
                        origin: TextureInputOrigin::GlobalLoad {
                            instruction: root.instruction,
                            width: root.extent.bytes,
                            word_offset: load.word_offset,
                        },
                    })?);
                }
            }
        }
        Some(())
    }
}

// Private qualification arrays; shared catalogue key arrays stay shared.
const ARC: usize = 2 * size_of::<usize>();
impl Plan {
    pub(in crate::graphics::guest_shaders::resident) fn private_bytes(&self) -> usize {
        size_of::<Self>()
            + ARC
            + self.picks.capacity() * size_of::<Pick>()
            + self
                .picks
                .iter()
                .map(|p| p.groups.capacity() * size_of::<usize>())
                .sum::<usize>()
            + tree::<usize, BTreeSet<u32>>(self.fixed.len())
            + self
                .fixed
                .values()
                .map(|s| tree::<u32, ()>(s.len()))
                .sum::<usize>()
            + tree::<usize, ()>(self.whole.len())
            + tree::<BankWord, ()>(self.dependencies.len())
    }
}
impl Selector {
    pub(in crate::graphics::guest_shaders::resident) fn private_bytes(
        &self,
        descriptors: &super::super::descriptors::Descriptors<CheckedView>,
    ) -> usize {
        size_of::<Self>()
            + ARC
            + self.groups.capacity() * size_of::<GroupSlots>()
            + self.fixed.capacity() * size_of::<usize>()
            + self
                .groups
                .iter()
                .zip(&descriptors.images)
                .filter(|(_, group)| group.elements.catalogue_owner().is_none())
                .map(|(slots, _)| arc(&slots.keys))
                .sum::<usize>()
    }
}
