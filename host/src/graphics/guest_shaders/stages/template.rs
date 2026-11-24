//! A recorded draw site retains its source program; each execution supplies operands.
use super::*;
use crate::graphics::{
    guest_commands::prefix_trace::CaptureTiming,
    guest_memory::{DescriptorPool, ReadResources},
    native_backend::Preparation,
};
use std::sync::{Mutex, Weak};
mod executable;
mod fragment_lead;
mod geometry;
mod invocation;
mod program;
mod registry;
mod selection;
mod sites;
pub(in crate::graphics) use invocation::{StageInvocation, StageInvocationRequest, StagePackets};
pub(super) use registry::Registry;
pub(in crate::graphics) use selection::StageSite;
pub(in crate::graphics) use sites::{StageProcedure, StageProcedures};

pub(in crate::graphics) struct StageTemplate {
    source: Arc<n::Source>,
    graphics: Option<Arc<GraphicsInterface>>,
    program: Arc<program::Program>,
    executables: Mutex<executable::Executables>,
    counts: Arc<registry::Counts>,
}

impl StageTemplate {
    /// The original compiled stage owns this IO proof. Changes in other stages
    /// do not replace this procedure's publication owner.
    fn qualifies(
        &self,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
    ) -> bool {
        Arc::ptr_eq(&self.source, source)
            && match (&self.graphics, graphics) {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    Arc::ptr_eq(a, b) || a.same_stage(b, self.program.analysis.program.stage)
                }
                _ => false,
            }
    }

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
        let source = &template.source;
        let mut timing = CaptureTiming::new(source.identity());
        self.recipes.requested(&self.compilation, &self.stable)?;
        timing.mark("demand");
        let program = &template.program;
        let (banks, sparse) = program.banks.capture(input.bindings, input.launch, true)?;
        let words = program.handles(source, &banks, input.launch);
        let geometry::Capture {
            banks,
            geometry,
            bound_loan,
            geometry_loan,
        } = input
            .site
            .capture_geometry(source, program, input.bindings, input.launch, banks)?;
        timing.mark("roots");
        let directory = Pools::new(resources, input.textures, input.samplers, records);
        let scope = resources.descriptor_scope();
        let selected = if let Some(selected) = input.site.lend(
            &words,
            directory.identities(program.descriptors),
            device.caps().null_descriptor,
            scope,
        ) {
            template
                .counts
                .indexed_material_lends
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            selected
        } else {
            let selected = self.recipes.select_material(
                source,
                &program.analysis,
                program.descriptors,
                words,
                &directory,
                device.caps(),
                Some(&program.qualification),
            )?;
            input.site.remember(&selected, scope);
            selected
        };
        super::super::input_lineage::capture(
            source,
            input.bindings,
            program.windows.owner_mask(),
            &selected.material,
        );
        timing.mark("material");
        let constant_policy = program.banks.policy.project(input.launch, device.caps());
        let executable = template.executable(
            &selected.material,
            &mut self.compilation,
            constant_policy,
            device.caps(),
        )?;
        timing.mark("executable");
        let pointer_witness = roots::indexed::append(
            &geometry.tables,
            &banks,
            source,
            input.launch,
            resources,
            &mut self.recipes.pointers,
            &geometry.windows,
            device.trace_fault_source(&source.identity()),
        );
        timing.mark("pointer-witness");
        use std::sync::atomic::Ordering::Relaxed;
        template
            .counts
            .bound_loans
            .fetch_add(u64::from(bound_loan), Relaxed);
        template
            .counts
            .geometry_loans
            .fetch_add(u64::from(geometry_loan), Relaxed);
        if sparse.banks != 0 {
            template
                .counts
                .sparse_banks
                .fetch_add(sparse.banks, Relaxed);
            template
                .counts
                .sparse_dense_bytes
                .fetch_add(sparse.dense_bytes, Relaxed);
            template
                .counts
                .sparse_words
                .fetch_add(sparse.words, Relaxed);
        }
        template.counts.invocation_captures.fetch_add(1, Relaxed);
        let (witness, extra) = match pointer_witness {
            Ok(expansion) => (Ok(expansion.witness), expansion.windows),
            Err(error) => (Err(error), Vec::new()),
        };
        let operands = input.site.operands(banks, &geometry, extra);
        Ok(StageInvocation::new(
            template.clone(),
            executable,
            constant_policy,
            selected,
            scope.clone(),
            operands,
            witness,
            input.words,
            input.launch,
            input.site.clone(),
        ))
    }
}
