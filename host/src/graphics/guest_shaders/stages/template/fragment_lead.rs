//! Nominate executable types, never a material, a native view or a packet.
use super::*;

impl State {
    pub(in crate::graphics) fn has_fragment_product(&self, source: &n::Source) -> bool {
        self.compilation
            .products
            .get(&source.identity())
            .is_some_and(|products| {
                products
                    .iter()
                    .any(|product| product.artifact.strong_count() != 0)
            })
    }

    pub(in crate::graphics) fn preview_fragment(
        &mut self,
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
            &mut self.recipes.catalogues,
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
