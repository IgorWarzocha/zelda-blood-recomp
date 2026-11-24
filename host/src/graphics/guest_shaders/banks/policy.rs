//! Native bank proofs use source-declared storage kinds and extents, not
//! invocation word values. Only an actual launch patch changes their policy.
use super::*;

pub(super) enum Storage {
    Source { offset: usize, len: usize },
    Private(usize),
    Mutable,
}

pub(in crate::graphics::guest_shaders) struct Policy {
    readonly: u32,
    domain: bool,
    compute: bool,
    first_instance_constant: bool,
}

impl Policy {
    pub(super) fn new(analysis: &n::Analysis, storage: impl Fn(usize) -> Storage) -> Self {
        let mut domain = analysis.qualified_constant_bytes.is_some_and(|bytes| {
            matches!(storage(1), Storage::Source { offset, len }
                if offset == analysis.program.constants_offset as usize
                    && len == analysis.program.constants_bytes as usize
                    && offset.is_multiple_of(4) && len >= bytes as usize)
        });
        let mut readonly = 0;
        for used in &analysis.native_constants {
            let slot = usize::from(used.bank);
            let (private, covers) = match storage(slot) {
                Storage::Source { offset, len } => (
                    true,
                    offset.is_multiple_of(4) && len >= used.minimum_bytes as usize,
                ),
                Storage::Private(len) if len != 0 => (true, len >= used.minimum_bytes as usize),
                _ => (false, false),
            };
            readonly |= u32::from(private) << slot;
            domain &= used.minimum_bytes == 0 || covers;
        }
        Self {
            readonly,
            domain,
            compute: analysis.program.stage == n::Stage::Compute,
            first_instance_constant: analysis.first_instance_constant,
        }
    }

    pub fn binding_alignment(caps: &nvn::GpuCaps) -> u64 {
        caps.limits
            .min_uniform_buffer_offset_alignment
            .max(caps.limits.min_storage_buffer_offset_alignment)
    }

    pub fn project(&self, launch: Launch, caps: &nvn::GpuCaps) -> (u32, bool) {
        self.project_aligned(launch, Self::binding_alignment(caps))
    }

    pub fn project_aligned(&self, launch: Launch, alignment: u64) -> (u32, bool) {
        // Data buffers honour the device's storage/uniform alignments. The
        // ordered compute argument copy is private to its eventual reader.
        let patch = launch
            .driver_patch()
            .filter(|&patch| patch != (0x644, 4) || self.first_instance_constant);
        let mutable_c0 = patch.is_some() && !(self.compute && patch == Some((4, 12)));
        (
            self.readonly & !u32::from(mutable_c0),
            self.domain && alignment >= 4 && alignment.is_multiple_of(4),
        )
    }
}
