//! Dedicated ASTC LDR decode, independent of guest compute pipelines.
//! Sources, precompiled shader provenance and MIT terms are in LICENSE.
mod device;
mod pipeline;
mod record;
mod resources;
mod tables;
mod upload;

pub use device::{AstcBinding, AstcPipeline, create_astc_pipeline};
pub use tables::TABLES as ASTC_TABLES;

#[derive(Default)]
pub(in super::super) struct Decoder {
    pipeline: Option<AstcPipeline>,
    // Queue-ordered resident uploads reuse one decoder workspace. Teardown is
    // device-idle; growth retires the previous workspace through submission.
    workspace: Option<resources::Resources>,
    stats: record::Stats,
}

impl Decoder {
    // Graphics teardown runs only once the device has become idle.
    pub(super) fn destroy(&mut self, device: &ash::Device) {
        if let Some(workspace) = self.workspace.take() {
            workspace.destroy(device);
        }
        *self = Self::default();
    }
}
