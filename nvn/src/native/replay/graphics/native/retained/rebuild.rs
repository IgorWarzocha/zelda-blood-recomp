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
        stage::Device::current(self).specialization(root, key)
    }

    pub(super) fn rebuild_graphics_recipe(
        &mut self,
        root: &Path,
        record: Record,
        alternative: Option<Alternative<'_>>,
    ) -> Result<Option<Rebuilt>, Error> {
        let device = stage::Device::current(self);
        let mut products = Vec::new();
        if let Some(Alternative::Image { index, stage }) = alternative {
            if record.requests.get(index) != Some(&stage.request) {
                eprintln!("nvn: image pipeline projection unavailable reason=stage-link-changed");
                return Ok(None);
            }
        }
        for (index, key) in record.requests.iter().enumerate() {
            let Some((source, mut spec)) = device.specialization(root, *key)? else {
                return Ok(None);
            };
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
            let Some(stage) =
                stage::Checked::load(&mut self.native_compiler, *key, source, spec, projected)?
            else {
                return Ok(None);
            };
            products.push(stage.publish(self, device, alternative.is_none())?);
        }
        self.build_retained_graphics_recipe(record, &products, alternative)
    }

    pub(super) fn build_retained_graphics_recipe(
        &mut self,
        mut record: Record,
        products: &[stage::Product],
        alternative: Option<Alternative<'_>>,
    ) -> Result<Option<Rebuilt>, Error> {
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
