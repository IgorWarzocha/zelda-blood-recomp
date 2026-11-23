//! Logical source completion borrows the original preparation owner, not the queue.
use super::{Preparation, Shared};
use crate::{
    Error, Program, Recording,
    program::{Compiled, RecordingMode},
};
use std::sync::{Arc, atomic::Ordering};

/// Retains the original device identity, live mapping epoch and clock/window
/// publication. It cannot resolve new guest addresses, change mappings or submit.
#[derive(Clone)]
pub struct Sealing(Arc<Shared>);

impl Preparation {
    pub fn sealing(&self) -> Sealing {
        Sealing(self.0.clone())
    }
}

impl Sealing {
    /// Seal already captured operands for ordered issue. Physical execution and
    /// its current resource admission remain with the original queue consumer.
    pub fn finish_linkable(&self, owned: Recording) -> Result<Program, Error> {
        finish(&self.0, owned, RecordingMode::Ordered)
    }
}

pub(super) fn finish(
    owner: &Shared,
    mut owned: Recording,
    mode: RecordingMode,
) -> Result<Program, Error> {
    owned.validate(&owner.ctx, &owner.mappings)?;
    if !owned.pipelines_ready()? {
        return Err(Error::Invalid("recording has an unresolved pipeline"));
    }
    let ops = owned.ops.len() as u64;
    let program = Compiled::finish(owned, owner.clock.get(), owner.window_extent(), mode)?;
    owner.ctx.work.ops.fetch_add(ops, Ordering::Relaxed);
    Ok(program)
}
