//! Compile-only interpretation of a future immutable graphics recipe.
use super::*;
use crate::record::Body;

impl Executor {
    pub(in crate::native::replay) fn anticipate_graphics(
        &mut self,
        runtime: &Runtime,
        command: &Body,
    ) -> Result<(), Error> {
        let mesh = matches!(command, Body::DrawMesh(_) | Body::DrawMeshInd(_));
        let primitive = match command {
            Body::Draw(draw) => {
                self.graphics.base_instance =
                    u32::try_from(draw.base_instance).map_err(|_| Error::Argument)?;
                draw.primitive
            }
            Body::DrawIdx(draw) => {
                self.graphics.base_instance =
                    u32::try_from(draw.base_instance).map_err(|_| Error::Argument)?;
                draw.primitive
            }
            Body::DrawIdxInd(draw) => draw.primitive,
            Body::DrawMesh(draw) => {
                self.graphics.mesh_first = draw.first;
                if draw.is_3d {
                    self.graphics.mesh_dim = draw.count;
                }
                4
            }
            Body::DrawMeshInd(_) => 4,
            _ => return Err(Error::Argument),
        };
        let state = self.graphics.snapshot.clone();
        if !state.render {
            return Ok(());
        }
        let targets = state.targets.as_ref().ok_or(Error::Argument)?;
        let mut formats = Vec::with_capacity(targets.count as usize);
        let mut attached = Vec::new();
        for target in targets.color.iter().take(targets.count as usize) {
            if let Some(target) = target {
                let (format, aspect) = self.native_attachment_format(runtime, *target)?;
                if aspect != v::ImageAspectFlags::COLOR {
                    return Err(Error::Argument);
                }
                formats.push(format);
                attached.push(*target);
            } else {
                formats.push(v::Format::UNDEFINED);
            }
        }
        let mut depth = v::Format::UNDEFINED;
        let mut stencil = v::Format::UNDEFINED;
        if let Some(target) = targets.depth {
            let (format, aspect) = self.native_attachment_format(runtime, target)?;
            if aspect == v::ImageAspectFlags::COLOR {
                return Err(Error::Argument);
            }
            if aspect.contains(v::ImageAspectFlags::DEPTH) {
                depth = format;
            }
            if aspect.contains(v::ImageAspectFlags::STENCIL) {
                stencil = format;
            }
            attached.push(target);
        }
        let samples = self.native_graphics_samples(runtime, &attached)?;
        let sources = self.native_graphics_sources(runtime, &state, mesh)?;
        let draw = Draw {
            primitive,
            count: 1,
            instances: 1,
            first: 0,
            base_vertex: 0,
            first_instance: self.graphics.base_instance,
            index: None,
        };
        let products = self
            .native_graphics_products_for(runtime, &state, &draw, &sources, &formats, true, None)?;
        let recipe = self
            .native_draw_recipes
            .get(products.iter().map(|stage| &stage.product));
        let layout = vertex::Layout::new(&state, &recipe.inputs.clone()?)?;
        let primitive = if mesh {
            recipe.mesh_primitive.clone()?
        } else {
            primitive
        };
        let shading = state.shading_rate.native(recipe.selector)?.0;
        let plan = self.native_graphics_plan(
            &state,
            primitive,
            recipe,
            &formats,
            depth,
            stencil,
            &layout.bindings,
            &layout.attributes,
            shading,
            mesh,
            samples,
        )?;
        let Some(permit) = self
            .native_pipelines
            .reserve_anticipated(&mut self.gpu, &plan.key)?
        else {
            return Ok(());
        };
        let id = self.id()?;
        let code = plan
            .recipe
            .products
            .iter()
            .map(|stage| g::PreparationShaderStage {
                stage: native_shader::flags(stage.artifact.stage),
                spirv: g::ShaderWords::retain(pipeline::ProductWords(stage.clone())),
            })
            .collect();
        let job = self.graphics_pipeline_state(
            id,
            &state,
            primitive,
            code,
            &plan.recipe.declarations,
            &formats,
            depth,
            stencil,
            &layout.bindings,
            &layout.attributes,
            self.depth_minus_w,
            mesh,
            &plan.recipe.masks,
            shading,
        )?;
        self.native_pipelines
            .anticipate_graphics(permit, plan.key, job, plan.options)
    }
}
