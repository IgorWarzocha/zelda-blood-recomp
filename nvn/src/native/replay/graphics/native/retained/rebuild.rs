//! Resolve retained requests using current compiler/device facts and normal keys.
use super::*;

type Rebuilt = (Job, native_shader::pipeline::Key, Option<families::Fetch>);

#[derive(Clone, Copy)]
pub(super) enum Alternative<'a> {
    Fetch(&'a families::Fetch),
    Image {
        index: usize,
        stage: &'a image_projection::Stage,
    },
}

impl Executor {
    pub(super) fn retained_stage_specialization(
        &self,
        root: &Path,
        key: [u8; 32],
    ) -> Result<Option<(n::Source, n::Specialization)>, Error> {
        let request = n::GraphicsRequest::load(root, key).map_err(Error::Unsupported)?;
        let source = request.load_source(root).map_err(Error::Unsupported)?;
        let stage = source
            .info()
            .map_err(|e| Error::Unsupported(e.to_string()))?
            .stage;
        let caps = self.gpu.native_capabilities();
        let flags = native_shader::flags(stage);
        if stage == n::Stage::Compute
            || !caps.shader_stages.contains(flags)
            || self.native_fault_source == Some(source.identity())
        {
            eprintln!(
                "nvn: retained graphics PSO unavailable stage={stage:?} diagnostic_or_unsupported=true; ordinary live dependency retained"
            );
            return Ok(None);
        }
        let subgroup = if caps.subgroup32_stages.contains(flags) {
            32
        } else {
            caps.subgroup_size
        };
        let mut spec = request.for_device(
            subgroup,
            caps.dynamic_texture_offsets,
            caps.cooperative_matrix,
            caps.preserved_float16,
            caps.denorm_flush_32,
        );
        native_shader::images::graphics_image_counts(
            stage,
            &mut spec,
            self.gpu.native_sampled_capacity_limit(true),
        );
        Ok(Some((source, spec)))
    }

    pub(super) fn rebuild_graphics_recipe(
        &mut self,
        root: &Path,
        mut record: Record,
        alternative: Option<Alternative<'_>>,
    ) -> Result<Option<Rebuilt>, Error> {
        let caps = self.gpu.native_capabilities();
        let mut products = Vec::new();
        if let Some(Alternative::Image { index, stage }) = alternative {
            if record.requests.get(index) != Some(&stage.request) {
                eprintln!("nvn: image pipeline projection unavailable reason=stage-link-changed");
                return Ok(None);
            }
        }
        for (index, key) in record.requests.iter().enumerate() {
            let Some((source, mut spec)) = self.retained_stage_specialization(root, *key)? else {
                return Ok(None);
            };
            let stage = source
                .info()
                .map_err(|e| Error::Unsupported(e.to_string()))?
                .stage;
            let mut projected = false;
            if let Some(Alternative::Image {
                index: selected,
                stage: expected,
            }) = alternative
            {
                if selected == index {
                    let projection = n::image_preparation_projection(&source, &spec);
                    let Ok(Some(projection)) = projection else {
                        eprintln!(
                            "nvn: image pipeline projection unavailable reason=current-interface-declined"
                        );
                        return Ok(None);
                    };
                    if source.identity() != expected.source
                        || projection.candidate.identity != expected.identity
                        || projection.retained_groups != expected.retained_groups
                    {
                        eprintln!(
                            "nvn: image pipeline projection unavailable reason=current-interface-changed"
                        );
                        return Ok(None);
                    }
                    spec = projection.candidate.specialization;
                    projected = true;
                }
            }
            let artifact = self
                .native_compiler
                .load_prepared(&source, &spec)
                .map_err(|e| Error::Unsupported(e.to_string()))?;
            let Some(artifact) = artifact else {
                eprintln!(
                    "nvn: retained graphics PSO current product unavailable request={key:02x?} projected={projected}; ordinary live dependency retained"
                );
                return Ok(None);
            };
            // A count-independent product can later serve different live
            // occupancies. Its representative request must already exist for
            // retained whole-draw keys, even before that first live consumer.
            if alternative.is_none() {
                self.native_compiler
                    .remember_live_request(&source, &spec)
                    .map_err(|error| Error::Unsupported(error.to_string()))?;
            }
            // Hypotheses never create observed requests, including unchanged
            // stages. Their first actual consumer records its real plan and
            // representative before a whole-draw recipe names the executable.
            let declarations = native_shader::images::declarations(
                stage,
                &spec.images,
                &spec.samplers,
                spec.runtime_sampled_images,
            )
            .into();
            let analysis = source
                .analysis()
                .map_err(|e| Error::Unsupported(e.to_string()))?;
            let product = self.native_products.get(
                source.identity(),
                &analysis,
                spec,
                declarations,
                caps,
                |_| Ok(artifact),
            )?;
            products.push(product);
        }
        let recipe = self.native_draw_recipes.get(products.iter());
        if record.interface_pending {
            let layout = vertex::Layout::new(&record.state, &recipe.inputs.clone()?)?;
            record.bindings = layout.bindings;
            record.attributes = layout.attributes;
            record.shading = record.state.shading_rate.native(recipe.selector)?.0;
            if record.mesh {
                record.primitive = recipe.mesh_primitive.clone()?;
            }
        }
        let mut fetch = families::Fetch::observed(&record, &recipe);
        if let Some(Alternative::Fetch(alternative)) = alternative {
            if !fetch
                .as_ref()
                .is_some_and(|current| current.compatible(alternative))
            {
                eprintln!(
                    "nvn: vertex family candidate unavailable reason=current-input-shape-changed; ordinary live dependency retained"
                );
                return Ok(None);
            }
            alternative.apply(&mut record);
            fetch = Some(alternative.clone());
        }
        // The startup setting owns clip convention; old records never override it.
        if record.negative != self.depth_minus_w {
            eprintln!("nvn: retained graphics clip convention rebuilt for current startup setting");
        }
        let plan = self.native_graphics_plan(
            &record.state,
            record.primitive,
            recipe,
            &record.formats,
            record.depth,
            record.stencil,
            &record.bindings,
            &record.attributes,
            record.shading,
            record.mesh,
            record.samples,
        )?;
        let id = self.id()?;
        let stages = products
            .iter()
            .map(|p| g::PreparationShaderStage {
                stage: native_shader::flags(p.artifact.stage),
                spirv: g::ShaderWords::retain(super::super::pipeline::ProductWords(p.clone())),
            })
            .collect();
        let job = self.graphics_pipeline_state(
            id,
            &record.state,
            record.primitive,
            stages,
            &plan.recipe.declarations,
            &record.formats,
            record.depth,
            record.stencil,
            &record.bindings,
            &record.attributes,
            self.depth_minus_w,
            record.mesh,
            &plan.recipe.masks,
            record.shading,
        )?;
        Ok(Some((
            Job {
                recipe: job,
                options: plan.options,
            },
            plan.key,
            fetch,
        )))
    }
}
