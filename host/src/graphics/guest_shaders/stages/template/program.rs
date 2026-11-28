//! Immutable preparation instructions retained by the original source owner.
use super::*;
use crate::graphics::guest_shaders::banks::program::Program as BankProgram;

enum Handle {
    Constant(u8, u32),
    Scalar(n::ScalarExpr),
    Unknown,
}

pub(super) struct Program {
    pub charge: Option<registry::Charge>,
    pub analysis: Arc<n::Analysis>,
    pub scalar: n::ScalarProgram,
    pub banks: BankProgram,
    pub windows: roots::AccessProgram,
    pub tables: roots::indexed::Program,
    pub qualification: resident::QualificationProgram,
    handles: Box<[Handle]>,
    hints: Box<[Option<(u8, u32, u32)>]>,
    pub descriptors: [bool; 2],
    pub scene_origin_reader: bool,
    pub geometry_uses_graphics_launch: bool,
    geometry_banks: u32,
    handle_banks: u32,
    handle_words: Option<Box<[(u8, u32)]>>,
}

impl Program {
    pub fn new(
        source: &Arc<n::Source>,
        analysis: Arc<n::Analysis>,
        scalar: n::ScalarProgram,
    ) -> Result<Self, BootFault> {
        let banks = BankProgram::new(&analysis)?;
        let windows = roots::AccessProgram::new(&analysis, &banks.shapes);
        let tables = roots::indexed::Program::new(&analysis, &banks.shapes);
        let qualification = resident::QualificationProgram::new(&analysis);
        let handles: Box<[Handle]> = analysis
            .images
            .iter()
            .map(|usage| match usage.handle {
                n::ImageHandle::Constant { bank, byte } => Handle::Constant(bank, byte),
                n::ImageHandle::Register { .. } => analysis
                    .image_handle_sources
                    .iter()
                    .find(|producer| producer.instruction == usage.instruction)
                    .map_or(Handle::Unknown, |producer| match &producer.value {
                        n::ImageHandleValue::Scalar(term) => Handle::Scalar(term.clone()),
                        n::ImageHandleValue::Loaded(_) => Handle::Unknown,
                    }),
            })
            .collect();
        let mut coordinates = Vec::new();
        let mut complete = true;
        for handle in &handles {
            match handle {
                Handle::Constant(bank, byte) => coordinates.push((*bank, *byte)),
                Handle::Scalar(term) => {
                    complete &= scalar
                        .visit_constant_words(term, |bank, byte| coordinates.push((bank, byte)));
                }
                Handle::Unknown => {}
            }
        }
        coordinates.retain(|&(bank, _)| usize::from(bank) < n::CBUF_COUNT);
        coordinates.sort_unstable();
        coordinates.dedup();
        let handle_banks = if complete {
            coordinates
                .iter()
                .fold(0, |mask, &(bank, _)| mask | (1 << bank))
        } else {
            u32::MAX
        };
        let handle_words = complete.then(|| coordinates.into_boxed_slice());
        let hints: Box<[Option<(u8, u32, u32)>]> = analysis
            .global_hint_keys()
            .iter()
            .map(|key| {
                (key.path.depth == 0).then_some(())?;
                Some((key.bank, key.byte, key.byte.checked_add(4)?))
            })
            .collect();
        let descriptors = [
            !analysis.images.is_empty(),
            analysis
                .images
                .iter()
                .copied()
                .any(descriptors::consumes_sampler),
        ];
        let scene_origin_reader = analysis.program.stage == n::Stage::Fragment
            && source.original_identity().map_err(fault)? == scene::ORIGIN_SOURCE;
        let geometry_banks = analysis
            .global_roots
            .iter()
            .map(|root| root.bank)
            .chain(analysis.indexed_global_roots.iter().map(|root| root.bank))
            .fold(scalar.constant_banks(), |mask, bank| mask | 1 << bank);
        let geometry_uses_graphics_launch = analysis.program.stage == n::Stage::Compute
            || (scalar.constant_banks() & 1 != 0)
            || windows.uses_graphics_launch(&analysis)
            || hints.iter().any(|hint| {
                hint.is_some_and(|(bank, lo, _)| {
                    bank == 0
                        && [0x644u32, 0x648, 0x8e0, 0x8e4, 0x8e8, 0x8f0]
                            .iter()
                            .any(|&at| lo < at + 4 && at < lo.saturating_add(8))
                })
            });
        Ok(Self {
            charge: None,
            analysis,
            scalar,
            banks,
            windows,
            tables,
            qualification,
            handles,
            hints,
            descriptors,
            scene_origin_reader,
            geometry_uses_graphics_launch,
            geometry_banks,
            handle_banks,
            handle_words,
        })
    }

    pub fn geometry_ignores_banks(&self) -> bool {
        self.geometry_banks == 0
    }

    pub fn same_geometry_banks(
        &self,
        before: &Banks,
        current: &Banks,
        slot0_unchanged: bool,
    ) -> bool {
        let mut banks = self.geometry_banks;
        if slot0_unchanged {
            banks &= !1;
        }
        while banks != 0 {
            let slot = banks.trailing_zeros() as usize;
            banks &= banks - 1;
            if !before
                .banks
                .get(slot)
                .zip(current.banks.get(slot))
                .is_some_and(|(before, current)| before.same_owner(current))
            {
                return false;
            }
        }
        true
    }

    pub fn same_handle_inputs(
        &self,
        source: &n::Source,
        changed_banks: u32,
        before: &SelectorWords,
        banks: &Banks,
        launch: Launch,
    ) -> bool {
        let groups = |launch| match launch {
            Launch::Compute(groups) => Some(groups),
            _ => None,
        };
        if before.uses_compute && groups(before.launch) != groups(launch) {
            return false;
        }
        let changed = self.handle_banks
            & (changed_banks | u32::from(before.launch.driver_patch() != launch.driver_patch()));
        // A changed C0 launch word or buffer binding may share a bank with
        // a selector. Only a changed selector input can alter its evaluation.
        changed == 0
            || self.handle_words.as_ref().is_some_and(|words| {
                words.iter().all(|&(bank, byte)| {
                    changed & (1 << bank) == 0
                        || before.banks.word(source, before.launch, bank, byte)
                            == banks.word(source, launch, bank, byte)
                })
            })
    }

    pub fn handles(&self, source: &n::Source, banks: Arc<Banks>, launch: Launch) -> SelectorWords {
        let mut read = |bank, byte| banks.word(source, launch, bank, byte);
        let mut uses_compute = false;
        let words = self
            .handles
            .iter()
            .map(|handle| match handle {
                Handle::Constant(bank, byte) => read(*bank, *byte),
                Handle::Unknown => None,
                Handle::Scalar(term) => term.eval_queued_uniform(&mut read).or_else(|| {
                    uses_compute |= self.analysis.program.stage == n::Stage::Compute;
                    if let Launch::Compute(groups) = launch {
                        self.scalar
                            .evaluator(groups, self.analysis.program.local_size)
                            .evaluate(term, &mut read)
                            .and_then(|(min, max)| (min == max).then_some(min))
                    } else {
                        None
                    }
                }),
            })
            .collect();
        SelectorWords {
            banks,
            launch,
            words,
            uses_compute,
        }
    }

    pub fn hints(&self, source: &n::Source, banks: &Banks, launch: Launch) -> Vec<Option<u64>> {
        self.hints
            .iter()
            .map(|query| {
                let (bank, lo, hi) = (*query)?;
                Some(
                    u64::from(banks.word(source, launch, bank, lo)?)
                        | u64::from(banks.word(source, launch, bank, hi)?) << 32,
                )
            })
            .collect()
    }

    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(self)
            + 2 * std::mem::size_of::<usize>()
            + self.banks.retained_bytes()
            + self.windows.retained_bytes()
            + self.tables.retained_bytes()
            + self.qualification.retained_bytes()
            + self
                .handle_words
                .as_deref()
                .map_or(0, std::mem::size_of_val)
            + std::mem::size_of_val(self.handles.as_ref())
            + std::mem::size_of_val(self.hints.as_ref())
    }
}

pub(super) struct SelectorWords {
    pub banks: Arc<Banks>,
    pub launch: Launch,
    pub words: Arc<[Option<u32>]>,
    uses_compute: bool,
}
