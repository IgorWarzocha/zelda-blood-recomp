//! Capture borrows the successful preparation's immutable diagnostic owner.
use super::{Check, NativeContext, n};
use std::{fmt::Write as _, sync::Arc};

pub(in crate::native) struct BindingCapture {
    stage: shader::Stage,
    source: shader::CacheKey,
    context: Arc<NativeContext>,
}

impl Check {
    pub(in crate::native::replay) fn binding_capture(&self) -> Option<BindingCapture> {
        Some(BindingCapture {
            stage: self.stage,
            source: self.key,
            context: self.native_context.clone()?,
        })
    }
}

impl BindingCapture {
    pub(in crate::native) fn append(
        &self,
        output: &mut String,
        stage: n::Stage,
        source: [u8; 32],
        state: u64,
    ) {
        let _ = writeln!(
            output,
            "stage_bound_context stage={stage:?} source={:02x?} root_state={state}",
            source
        );
        if self.stage != crate::native::replay::native_shader::portable_stage(stage)
            || self.source != source.into()
            || !self
                .context
                .state
                .as_ref()
                .is_some_and(|root| root.buffer == state)
        {
            let _ = writeln!(
                output,
                "bound_context=UNAVAILABLE reason=prepared_stage_identity_mismatch"
            );
            return;
        }
        let context = &self.context;
        let _ = writeln!(
            output,
            "bound_context=IMMUTABLE_PREPARATION_OBSERVATION program={} command={:#x?} replay_epoch={:?} observed_recorded_prefix={:?} provenance_complete=false admission_or_completion_proof=false",
            context.program_serial, context.command, context.replay_epoch, context.recorded
        );
        context.bound.append_capture(output);
    }
}
