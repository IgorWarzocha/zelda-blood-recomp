use super::{Error, Executor};
use crate::native::DeviceSession;

#[must_use]
pub(super) enum ComputeStep {
    Recorded,
}

impl Executor {
    pub(super) fn compute(
        &mut self,
        runtime: &DeviceSession,
        groups: [u32; 3],
    ) -> Result<ComputeStep, Error> {
        self.compute_arguments(runtime, groups, None, None)
    }

    pub(super) fn compute_indirect(
        &mut self,
        runtime: &DeviceSession,
        address: u64,
    ) -> Result<ComputeStep, Error> {
        if let Some(args) = self.indirect_arguments(runtime, address, 12)? {
            super::indirect::report("compute", true, "resident-arguments");
            self.compute_arguments(runtime, [0; 3], Some(args), Some(address))
        } else {
            super::indirect::report("compute", false, "unaligned-or-noncontiguous-arguments");
            self.materialize_texture_address(runtime, address, 12)?;
            let bytes = runtime.gpu_read(address, 12)?;
            let groups = std::array::from_fn(|i| {
                u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
            });
            self.compute_arguments(runtime, groups, None, Some(address))
        }
    }

    fn compute_arguments(
        &mut self,
        runtime: &DeviceSession,
        groups: [u32; 3],
        indirect: Option<vk::graphics::IndirectBuffer>,
        indirect_guest: Option<u64>,
    ) -> Result<ComputeStep, Error> {
        let serial = self
            .active
            .program
            .ok_or_else(|| Error::Unsupported("dispatch without compute program".into()))?;
        let program = runtime
            .shared
            .programs
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let stage = program
            .stages
            .iter()
            .find(|stage| stage.stage == shader::Stage::Compute)
            .ok_or_else(|| Error::Unsupported("bound program has no compute stage".into()))?;
        let source = stage.native.as_ref().ok_or_else(|| {
            Error::Unsupported("compute requires an original Ampere source".into())
        })?;
        self.native_compute(runtime, serial, source, groups, indirect, indirect_guest)
    }
}
