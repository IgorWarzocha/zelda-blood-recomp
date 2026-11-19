//! Required driver compilation needs immutable products and fetch declarations.
//! Live roots, texture input uploads and vertex/index buffers follow readiness.
use super::*;
use crate::native::DeviceSession;
use assembly::{Declaration, Fetch, Fixed, PreparedDraw};

pub(super) struct Plan {
    pub recipe: Arc<recipe::Recipe>,
    pub key: native_shader::pipeline::Key,
    pub options: vk::NativePipelineOptions,
    pub fixed_state: Option<g::NativeGraphicsState>,
    pub ready: Option<u64>,
}

impl Executor {
    pub(super) fn refreshed_draw_declaration(
        &mut self,
        state: &Snapshot,
        prepared: &PreparedDraw,
        stages: &[Prepared],
    ) -> Result<Option<Declaration>, Error> {
        let products = stages.iter().map(|stage| &stage.product);
        if prepared.plan.recipe.matches(products.clone()) {
            return Ok(None);
        }
        let recipe = self.programs.graphics.get(products);
        if Arc::ptr_eq(&prepared.plan.recipe, &recipe) {
            return Ok(None);
        }
        Ok(Some(Declaration {
            layout: recipe.vertex_layout(state)?,
            recipe,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn preflight_native_graphics_pipeline(
        &mut self,
        runtime: &DeviceSession,
        state: &Snapshot,
        draw: &Draw,
        products: &[native_shader::StageProduct],
        formats: &[v::Format],
        depth: v::Format,
        stencil: v::Format,
        mesh: bool,
        samples: u32,
    ) -> Result<(Arc<PreparedDraw>, shading_rate::Selected), Error> {
        let recipe = self
            .programs
            .graphics
            .get(products.iter().map(|stage| &stage.product));
        let fetch = Fetch::new(state, &recipe);
        let declaration =
            if let Some(declaration) = self.programs.graphics.assembly.fetch.get(&fetch) {
                self.programs.graphics.assembly.elided_fetch += 1;
                declaration
            } else {
                let declaration = Arc::new(Declaration {
                    layout: recipe.vertex_layout(state)?,
                    recipe: recipe.clone(),
                });
                self.programs
                    .graphics
                    .assembly
                    .fetch
                    .insert(fetch, declaration.clone());
                declaration
            };
        let primitive = if mesh {
            recipe.mesh_primitive.clone()?
        } else {
            draw.primitive
        };
        let selected = state.shading_rate.select(recipe.selector)?;
        let shading = selected.native;
        let witness = Fixed::new(
            state,
            &declaration,
            primitive,
            formats,
            depth,
            stencil,
            samples,
            mesh,
            shading,
            self.depth_minus_w,
        );
        let ready = self.programs.graphics.assembly.ready.get(&witness);
        self.programs.graphics.assembly.preflight(ready.as_deref());
        if let Some(ready) = ready {
            // The receipt skips discovery, not progress or failure delivery
            // for other jobs in the shared required/anticipated session.
            self.programs
                .pipelines
                .poll_required(&mut self.gpu, &mut self.native_pipeline_counts)?;
            return Ok((ready, selected));
        }
        let layout = &declaration.layout;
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
        // Replay's generic IDs are renderer-lifetime installations. This is
        // published only after the owner installed it, never for a pending job.
        let ready = Arc::new(PreparedDraw {
            declaration,
            plan,
            primitive,
        });
        self.programs
            .graphics
            .assembly
            .ready
            .insert(witness, ready.clone());
        Ok((ready, selected))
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
