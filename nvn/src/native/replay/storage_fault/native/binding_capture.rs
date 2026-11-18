//! Capture projects immutable facts without sharing the mutable launch owner.
use super::{Check, bindings::CapturedBindings, n};
use std::fmt::Write as _;

pub(in crate::native) struct BindingCapture {
    stage: shader::Stage,
    source: shader::CacheKey,
    program: u64,
    command: Option<crate::native::provenance::Command>,
    replay_epoch: Option<crate::native::ReplayEpoch>,
    recorded: Option<vk::Recorded>,
    state: Option<u64>,
    bound: CapturedBindings,
}

impl Check {
    pub(in crate::native::replay) fn binding_capture(&self) -> Option<BindingCapture> {
        let context = self.native_context.as_ref()?;
        Some(BindingCapture {
            stage: self.stage,
            source: self.key,
            program: context.program_serial,
            command: context.command,
            replay_epoch: context.replay_epoch,
            recorded: context.recorded,
            state: context.state.as_ref().map(|root| root.buffer),
            bound: context.evidence.as_ref()?.bound.capture(),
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
            || self.state != Some(state)
        {
            let _ = writeln!(
                output,
                "bound_context=UNAVAILABLE reason=prepared_stage_identity_mismatch"
            );
            return;
        }
        let _ = writeln!(
            output,
            "bound_context=IMMUTABLE_PREPARATION_OBSERVATION program={} command={:#x?} replay_epoch={:?} observed_recorded_prefix={:?} provenance_complete=false admission_or_completion_proof=false",
            self.program, self.command, self.replay_epoch, self.recorded
        );
        self.bound.append_capture(output);
    }
}
