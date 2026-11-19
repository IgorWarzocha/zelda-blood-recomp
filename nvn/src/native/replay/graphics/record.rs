//! Resource bindings retain live leases; pure setters share the register decoder.
use super::{Error, Executor};
use crate::record::*;

impl Executor {
    pub(in crate::native::replay) fn graphics_record(
        &mut self,
        body: &Body,
    ) -> Result<bool, Error> {
        match body {
            Body::SetRt(targets) => {
                if !(0..=8).contains(&targets.count) {
                    return Err(Error::Argument);
                }
                if self
                    .active
                    .graphics
                    .snapshot
                    .targets
                    .as_deref()
                    .is_some_and(|bound| &**bound == targets)
                {
                    return Ok(true);
                }
                self.active.graphics._texture_leases =
                    self.texture_owners.records(std::slice::from_ref(body));
                self.active.graphics.snapshot.targets =
                    Some(std::sync::Arc::new(super::state::TargetSet::new(*targets)));
                return Ok(true);
            }
            Body::BindVrsImage(bind) => {
                self.active.graphics._shading_rate_leases =
                    self.texture_owners.records(std::slice::from_ref(body));
                let state = &mut self.active.graphics.snapshot.shading_rate;
                state.image = (bind.texture.value() != 0).then_some(*bind);
                state.bound = state.image.is_some();
                return Ok(true);
            }
            Body::BindState(bind) if bind.kind == BindStateKind::RecordingMode => {
                return Err(Error::Argument);
            }
            Body::BindState(bind) if bind.kind == BindStateKind::PatchSize => {
                let word = u64::from_le_bytes(bind.bytes[..8].try_into().unwrap());
                let size = u32::try_from(word).map_err(|_| Error::Argument)?;
                if !(1..=32).contains(&size) {
                    // Preserve the ordinary failing command's partial state.
                    // Invalid records never enter an immutable register run.
                    self.active.graphics.snapshot.patch_size = size;
                    return Err(Error::Argument);
                }
            }
            _ => {}
        }
        let mut patch = crate::recording::GraphicsRegisters::default();
        let handled = patch.push(body).map_err(|error| match error {
            crate::recording::RegisterError::Argument => Error::Argument,
            crate::recording::RegisterError::Unsupported(reason) => {
                Error::Unsupported(reason.into())
            }
        })?;
        if handled {
            self.apply_graphics_registers(&patch);
        }
        Ok(handled)
    }
}
