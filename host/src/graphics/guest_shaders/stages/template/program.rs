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
}

impl Program {
    pub fn new(
        source: &Arc<n::Source>,
        analysis: Arc<n::Analysis>,
        scalar: n::ScalarProgram,
    ) -> Result<Self, BootFault> {
        let banks = BankProgram::new(analysis.program, &analysis.constants)?;
        let windows = roots::AccessProgram::new(&analysis, &banks.shapes);
        let tables = roots::indexed::Program::new(&analysis, &banks.shapes);
        let qualification = resident::QualificationProgram::new(&analysis);
        let handles = analysis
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
        let hints = analysis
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
        })
    }

    pub fn handles(&self, source: &n::Source, banks: &Banks, launch: Launch) -> Vec<Option<u32>> {
        let mut read = |bank, byte| banks.word(source, launch, bank, byte);
        self.handles
            .iter()
            .map(|handle| match handle {
                Handle::Constant(bank, byte) => read(*bank, *byte),
                Handle::Unknown => None,
                Handle::Scalar(term) => term.eval_queued_uniform(&mut read).or_else(|| {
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
            .collect()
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
            + std::mem::size_of_val(self.handles.as_ref())
            + std::mem::size_of_val(self.hints.as_ref())
    }
}
