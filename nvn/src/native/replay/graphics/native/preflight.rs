//! Required driver compilation needs immutable products and fetch declarations.
//! Live roots, texture input uploads and vertex/index buffers follow readiness.
use super::*;

pub(super) struct Plan {
    pub recipe: Arc<recipe::Recipe>,
    pub key: native_shader::pipeline::Key,
    pub options: vk::NativePipelineOptions,
    pub fixed_state: Option<g::NativeGraphicsState>,
    pub ready: Option<u64>,
}

impl Executor {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn preflight_native_graphics_pipeline(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        draw: &Draw,
        products: &[native_shader::StageProduct],
        formats: &[v::Format],
        depth: v::Format,
        stencil: v::Format,
        mesh: bool,
        samples: u32,
    ) -> Result<(Plan, vertex::Layout, shading_rate::Selected), Error> {
        let recipe = self
            .native_draw_recipes
            .get(products.iter().map(|stage| &stage.product));
        let layout = vertex::Layout::new(state, &recipe.inputs.clone()?)?;
        let primitive = if mesh {
            recipe.mesh_primitive.clone()?
        } else {
            draw.primitive
        };
        let selected = state.shading_rate.select(recipe.selector)?;
        let shading = selected.native;
        let mut plan = self.native_graphics_plan(
            state,
            primitive,
            recipe,
            formats,
            depth,
            stencil,
            &layout.bindings,
            &layout.attributes,
            shading,
            mesh,
            samples,
        )?;
        self.retain_graphics_recipe(
            state,
            primitive,
            &plan,
            formats,
            depth,
            stencil,
            &layout.bindings,
            &layout.attributes,
            shading,
            mesh,
        )?;
        let (id, _, _) = self.native_graphics_pipeline(
            runtime,
            state,
            primitive,
            &plan,
            None,
            formats,
            depth,
            stencil,
            &layout.bindings,
            &layout.attributes,
            shading,
            mesh,
            None,
        )?;
        plan.ready = Some(id);
        Ok((plan, layout, selected))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn native_graphics_plan(
        &self,
        state: &Snapshot,
        primitive: i32,
        recipe: Arc<recipe::Recipe>,
        formats: &[v::Format],
        depth: v::Format,
        stencil: v::Format,
        bindings: &[v::VertexInputBindingDescription],
        attributes: &[v::VertexInputAttributeDescription],
        shading: g::ShadingRateState,
        mesh: bool,
        samples: u32,
    ) -> Result<Plan, Error> {
        let dynamic = self.gpu.native_dynamic_graphics_supported();
        let dynamic_output = dynamic && self.gpu.native_dynamic_output_supported();
        let fixed_state = if dynamic {
            let (raster, depth_state) = self.graphics_fixed_state(
                state,
                super::super::enums::topology(primitive)?,
                depth,
                stencil,
                mesh,
            )?;
            Some(g::NativeGraphicsState {
                raster,
                depth: depth_state,
                sample_mask: state.sample_mask,
                alpha_to_coverage: state.alpha_to_coverage,
                negative_one_to_one: self.depth_minus_w,
                blend_constants: state.blend_color,
                output: if dynamic_output {
                    let (colors, logic_op) =
                        self.graphics_output_state(state, formats, &recipe.masks)?;
                    Some(g::NativeOutputState::new(&colors, logic_op).map_err(Error::Renderer)?)
                } else {
                    None
                },
            })
        } else {
            None
        };
        let caps = self.gpu.native_capabilities();
        let options = vk::NativePipelineOptions {
            rasterization_samples: samples,
            subgroup32: caps.subgroup32_stages & recipe.flags,
            patch_control_points: if recipe.flags.intersects(
                v::ShaderStageFlags::TESSELLATION_CONTROL
                    | v::ShaderStageFlags::TESSELLATION_EVALUATION,
            ) {
                state.patch_size
            } else {
                0
            },
            ..Default::default()
        };
        let mut device =
            native_shader::pipeline::Device::new(caps, dynamic, self.gpu.supports_provoking_last());
        device.dynamic_output = dynamic_output;
        let key = key::graphics(
            state,
            primitive,
            &recipe,
            formats,
            depth,
            stencil,
            bindings,
            attributes,
            &recipe.masks,
            shading,
            mesh,
            &options,
            device,
            self.depth_minus_w,
        );
        Ok(Plan {
            recipe,
            key,
            options,
            fixed_state,
            ready: None,
        })
    }
}
