//! A recorded draw site retains its source program; each execution supplies operands.
use super::*;
use crate::graphics::{
    guest_memory::{DescriptorPool, ReadResources},
    native_backend::Preparation,
};
use std::sync::{Mutex, Weak};
mod executable;
mod invocation;
mod program;
mod registry;
pub(in crate::graphics) use invocation::{StageInvocation, StageInvocationRequest};
pub(super) use registry::Registry;

pub(in crate::graphics) struct StageTemplate {
    source: Arc<n::Source>,
    graphics: Option<Arc<GraphicsInterface>>,
    program: Arc<program::Program>,
    executables: Mutex<executable::Executables>,
    counts: Arc<registry::Counts>,
}

impl StageTemplate {
    pub(in crate::graphics) fn scene_origin_reader(&self) -> bool {
        self.program.scene_origin_reader
    }
}

impl State {
    pub(in crate::graphics) fn stage_template(
        &mut self,
        source: Arc<n::Source>,
        graphics: Option<Arc<GraphicsInterface>>,
    ) -> Result<Arc<StageTemplate>, BootFault> {
        self.recipes
            .templates
            .get(source, graphics, &mut self.recipes.scalar_programs)
    }

    pub(in crate::graphics) fn capture_template(
        &mut self,
        template: &Arc<StageTemplate>,
        device: &mut Preparation,
        resources: &ReadResources,
        input: StageInvocationRequest<'_>,
        records: &nvn::RecordingPool,
    ) -> Result<StageInvocation, BootFault> {
        self.recipes.requested(&self.compilation, &self.stable)?;
        let source = &template.source;
        let program = &template.program;
        let banks = program.banks.capture(input.bindings, input.launch)?;
        let words = program.handles(source, &banks, input.launch);
        let mut windows = program.windows.capture(
            &program.analysis,
            input.bindings,
            &banks,
            source,
            input.launch,
            &program.scalar,
        )?;
        let tables = program.tables.capture(
            &program.analysis,
            &banks,
            source,
            input.launch,
            &program.scalar,
        );
        let hints = program.hints(source, &banks, input.launch);
        let directory = Pools::new(resources, input.textures, input.samplers, records);
        let selected = self.recipes.select_material(
            source,
            &program.analysis,
            program.descriptors,
            words,
            &directory,
            device.caps(),
            Some(&program.qualification),
        )?;
        let executable = template.executables.lock().map_err(fault)?.select(
            template,
            &selected.material,
            &mut self.compilation,
            device.caps(),
        )?;
        let pointer_witness = roots::indexed::append(
            tables,
            &banks,
            source,
            input.launch,
            resources,
            &mut self.recipes.pointers,
            &mut windows,
            device.trace_fault_source(&source.identity()),
        )?;
        selected.material.admit_inputs(device)?;
        template
            .counts
            .invocation_captures
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(StageInvocation::new(
            template.clone(),
            executable,
            selected,
            resources.descriptor_scope().clone(),
            banks,
            windows,
            pointer_witness,
            hints,
            input.words,
            input.launch,
        ))
    }
}
