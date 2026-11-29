//! A recorded draw site retains its source program; each execution supplies operands.
use super::*;
use crate::graphics::{
    guest_memory::{DescriptorPool, ReadResources},
    native_backend::Preparation,
};
use std::sync::{Mutex, RwLock, Weak};
mod executable;
mod fragment_lead {
    //! Nominate executable types, never a material, a native view or a packet.
    use super::*;

    impl State {
        pub(in crate::graphics) fn has_fragment_product(&self, source: &n::Source) -> bool {
            let compilation = self.compilation.lock().unwrap();
            compilation
                .products
                .get(&source.identity())
                .is_some_and(|products| {
                    products
                        .iter()
                        .any(|product| product.artifact.strong_count() != 0)
                })
        }

        pub(in crate::graphics) fn preview_fragment(
            &self,
            procedure: &StageProcedure,
            resources: &ReadResources,
            bindings: &dyn BindingRead,
            launch: Launch,
            textures: Option<&DescriptorPool>,
            samplers: Option<&DescriptorPool>,
            gpu: &nvn::GpuCaps,
            records: &nvn::RecordingPool,
        ) {
            let template = &procedure.program;
            let program = &template.program;
            let analysis = &program.analysis;
            if analysis.program.stage != n::Stage::Fragment
                || !(1..=96).contains(&analysis.images.len())
            {
                return;
            }
            let source = &template.source;
            let Ok(words) = procedure
                .site
                .preview_words(source, program, bindings, launch)
            else {
                return;
            };
            // Only recorded words and the frozen submission descriptor book can
            // type this projection. A GPU-derived word stays opaque; it can lend
            // an existing complete sampled catalogue but cannot create one here.
            let pools = Pools::new(resources, textures, samplers, records).compile_only();
            let Ok(stamps) = pools.stamps(program.descriptors) else {
                return;
            };
            let witnesses = stamps.map(|stamp| stamp.map(|stamp| stamp.witness()));
            let Ok(layout) = Descriptors::select(
                analysis,
                &words,
                &pools,
                &self.recipes.catalogues,
                &witnesses,
                gpu.null_descriptor,
            ) else {
                return;
            };
            let (readonly_constant_banks, qualified_constant_domain) =
                program.banks.policy.project(launch, gpu);
            let mut spec = n::Specialization {
                readonly_constant_banks,
                qualified_constant_domain,
                ..Default::default()
            };
            if let Some(interface) = &template.graphics {
                interface.specialize(n::Stage::Fragment, &mut spec);
            }
            layout.specialize(&mut spec);
            let Ok(spec) = startup::ShaderCaps::from(gpu).specialize(source, spec) else {
                return;
            };
            if let Ok(request) = n::ExecutableRequest::new(source.clone(), spec) {
                self.shader_lead.fragment(request);
            }
        }
    }
}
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
    executables: RwLock<executable::Executables>,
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
        &self,
        source: Arc<n::Source>,
        graphics: Option<Arc<GraphicsInterface>>,
    ) -> Result<Arc<StageTemplate>, BootFault> {
        self.recipes
            .templates
            .get(source, graphics, &self.recipes.scalar_programs)
    }

    pub(in crate::graphics) fn capture_template(
        &self,
        template: &Arc<StageTemplate>,
        device: &mut Preparation,
        resources: &ReadResources,
        input: StageInvocationRequest<'_>,
        records: &nvn::RecordingPool,
    ) -> Result<StageInvocation, BootFault> {
        let source = &template.source;
        self.recipes.requested(&self.stable)?;
        let program = &template.program;
        let geometry::Capture {
            banks,
            words,
            sparse,
            geometry,
            bound_loan,
            geometry_loan,
        } = input
            .site
            .capture_geometry(source, program, input.bindings, input.launch)?;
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
                words.clone(),
                &directory,
                device.caps(),
                Some(&program.qualification),
            )?;
            input.site.remember(&selected, scope, &words);
            selected
        };
        let constant_policy = program.banks.policy.project(input.launch, device.caps());
        let executable = template.executable(
            &selected.material,
            &self.compilation,
            &self.artifact_touch_epoch,
            constant_policy,
            device.caps(),
        )?;
        let pointer_witness = roots::indexed::append(
            &geometry.tables,
            &banks,
            source,
            input.launch,
            resources,
            &self.recipes.pointers,
            &geometry.windows,
            device.trace_fault_source(&source.identity()),
        );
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
