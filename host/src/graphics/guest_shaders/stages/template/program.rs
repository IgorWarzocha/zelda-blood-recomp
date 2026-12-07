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
    pub qualification: resident::QualificationProgram,
    handles: Box<[Handle]>,
    pub descriptors: [bool; 2],
    pub scene_origin_reader: bool,
    pub user_cbuf_extents: smallvec::SmallVec<[(u8, u32); 6]>,
    pub user_cbuf_mask: u32,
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
        let qualification = resident::QualificationProgram::new(source, &analysis);
        let windows = roots::AccessProgram::new(&analysis, qualification.written_ssbos());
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
        let user_cbuf_end: u8 = match analysis.program.stage {
            n::Stage::Geometry => 18,
            _ => 17,
        };
        let mut user_cbuf_extents = smallvec::SmallVec::new();
        let mut user_cbuf_mask = 0u32;
        for used in &analysis.native_constants {
            if used.bank >= 3 && used.bank < user_cbuf_end && used.minimum_bytes != 0 {
                user_cbuf_extents.push((used.bank, used.minimum_bytes));
                user_cbuf_mask |= 1u32 << used.bank;
            }
        }
        Ok(Self {
            charge: None,
            analysis,
            scalar,
            banks,
            windows,
            qualification,
            handles,
            descriptors,
            scene_origin_reader,
            user_cbuf_extents,
            user_cbuf_mask,
            handle_banks,
            handle_words,
        })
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
        if self.handles.is_empty() {
            static EMPTY: std::sync::OnceLock<Arc<[Option<u32>]>> = std::sync::OnceLock::new();
            return SelectorWords {
                banks,
                launch,
                words: EMPTY.get_or_init(|| Arc::from([])).clone(),
                uses_compute: false,
            };
        }
        let mut read = |bank, byte| banks.word(source, launch, bank, byte);
        let mut uses_compute = false;
        let words =
            self.handles
                .iter()
                .map(|handle| match handle {
                    Handle::Constant(bank, byte) => read(*bank, *byte),
                    Handle::Unknown => None,
                    Handle::Scalar(term) => self
                        .scalar
                        .eval_queued_uniform(term, &mut read)
                        .or_else(|| {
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

    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(self)
            + 2 * std::mem::size_of::<usize>()
            + self.banks.retained_bytes()
            + self.windows.retained_bytes()
            + self.qualification.retained_bytes()
            + self
                .handle_words
                .as_deref()
                .map_or(0, std::mem::size_of_val)
            + std::mem::size_of_val(self.handles.as_ref())
    }
}

pub(super) struct SelectorWords {
    pub banks: Arc<Banks>,
    pub launch: Launch,
    pub words: Arc<[Option<u32>]>,
    uses_compute: bool,
}
