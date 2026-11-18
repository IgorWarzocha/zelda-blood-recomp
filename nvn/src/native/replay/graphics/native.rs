//! Direct original-Ampere graphics with original compiler resource ownership.
use super::super::native_shader::{self, Prepared};
use super::super::phase_profile::Span;
use super::{Error, Executor, Runtime, draw::Draw, shading_rate, state::Snapshot, vertex};
use shader::native as n;
use std::sync::Arc;
use vk::graphics::{self as g, api as v};

mod indirect;
pub(super) use indirect::{MeshCount, MeshLaunch};
mod key;
mod lookahead;
mod pipeline;
mod preflight;
pub(super) mod recipe;
mod resources;
mod sources;
use sources::BoundSource;
mod stages;

impl Executor {
    pub(super) fn graphics_draw_native(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        draw: &Draw,
        indirect: Option<g::IndirectBuffer>,
        mesh: Option<MeshLaunch>,
    ) -> Result<(), Error> {
        let mut timing = Span::begin("native-draw", "bound-sources");
        let mut transients = Vec::new();
        self.begin_immutable_input_operation()?;
        let result = (|| {
            let sources = self.native_graphics_sources(runtime, state, mesh.is_some())?;
            timing.advance("image-plans");
            let image_plans =
                self.prepare_native_graphics_resources(runtime, state, &sources, &mut timing)?;
            timing.advance("targets");
            let attachment_mapping = runtime.pool_catalog()?.mapping_generation();
            let targets = self.graphics_targets(runtime, state)?;
            timing.advance("target-geometry");
            let samples = self.native_graphics_samples(runtime, &targets.written)?;
            let fragment = if self.gpu.scene_enabled() {
                sources
                    .iter()
                    .find(|bound| {
                        bound
                            .source
                            .info()
                            .is_ok_and(|info| info.stage == n::Stage::Fragment)
                    })
                    .map(|bound| bound.source.as_ref())
            } else {
                None
            };
            self.capture_scene_before_draw(runtime, state, fragment, &mut transients)?;
            let viewport = state.viewport.unwrap_or(crate::record::Viewport {
                x: 0.,
                y: 0.,
                width: targets.area.extent.width as f32,
                height: targets.area.extent.height as f32,
                near: state.depth_range[0],
                far: state.depth_range[1],
            });
            self.graphics.mesh_initial_stage = if sources.iter().any(|bound| {
                bound
                    .source
                    .info()
                    .is_ok_and(|info| info.stage == n::Stage::Task)
            }) {
                6
            } else {
                7
            };
            timing.advance("prepare-stages");
            let mut preparation = Span::begin("native-graphics-preparation", "compiler-products");
            let products = self.native_graphics_products(
                runtime,
                state,
                draw,
                &sources,
                &targets.color_formats,
                image_plans,
            )?;
            preparation.advance("pipeline-preflight");
            let (mut plan, layout, palette) = self.preflight_native_graphics_pipeline(
                runtime,
                state,
                draw,
                &products,
                &targets.color_formats,
                targets.depth_format,
                targets.stencil_format,
                mesh.is_some(),
                samples,
            )?;
            preparation.advance("live-stage-resources");
            let (stages, readonly) = self.prepare_native_graphics_stages(
                runtime,
                &sources,
                products,
                &targets.written,
                attachment_mapping,
                indirect.is_some() || mesh.and_then(|launch| launch.parameters).is_some(),
                &mut transients,
            )?;
            drop(preparation);
            timing.advance("vertex-index");
            let recipe = if plan
                .recipe
                .matches(stages.iter().map(|stage| &stage.product))
            {
                plan.recipe.clone()
            } else {
                self.native_draw_recipes
                    .get(stages.iter().map(|stage| &stage.product))
            };
            let layout = if Arc::ptr_eq(&recipe, &plan.recipe) {
                layout
            } else {
                vertex::Layout::new(state, &recipe.inputs.clone()?)?
            };
            let vertices = self.graphics_vertices_layout(
                runtime,
                state,
                layout,
                &mut transients,
                readonly.as_ref(),
                draw.index.is_none() && indirect.is_none() && mesh.is_none(),
            )?;
            let index = self.graphics_index(
                runtime,
                state,
                draw.index,
                draw.count,
                indirect,
                &mut transients,
                readonly.as_ref(),
            )?;
            let palette = palette.for_selector(&state.shading_rate, recipe.selector)?;
            let shading = palette.native;
            let masks = recipe.masks;
            if recipe.has_fragment {
                if !self.window_origin_upper {
                    recipe.lower_fragment_origin.clone()?;
                }
            } else if !state.discard
                && targets
                    .color_formats
                    .iter()
                    .any(|&format| format != v::Format::UNDEFINED)
            {
                return Err(Error::Unsupported(
                    "native color draw without fragment program".into(),
                ));
            }
            timing.advance("pipeline-key-create");
            let primitive = if mesh.is_some() {
                recipe.mesh_primitive.clone()?
            } else {
                draw.primitive
            };
            if !Arc::ptr_eq(&recipe, &plan.recipe) {
                plan = self.native_graphics_plan(
                    state,
                    primitive,
                    recipe.clone(),
                    &targets.color_formats,
                    targets.depth_format,
                    targets.stencil_format,
                    &vertices.bindings,
                    &vertices.attributes,
                    shading,
                    mesh.is_some(),
                    samples,
                )?;
            }
            let mut invocations = if pipeline::glyph_capture_selected(recipe.products.iter()) {
                self.prepare_vertex_invocations(
                    runtime,
                    &stages,
                    targets.area,
                    &targets.color_formats,
                    draw.instances,
                    indirect.is_some(),
                    &mut transients,
                )?
            } else {
                None
            };
            let (pipeline, fixed_state, capture_spirv) = self.native_graphics_pipeline(
                runtime,
                state,
                primitive,
                &plan,
                Some(
                    stages
                        .iter()
                        .map(|stage| stage.state_specialization.clone())
                        .collect(),
                ),
                &targets.color_formats,
                targets.depth_format,
                targets.stencil_format,
                &vertices.bindings,
                &vertices.attributes,
                shading,
                mesh.is_some(),
                invocations.as_ref().map(|capture| capture.address),
            )?;
            if let Some(capture) = &mut invocations {
                capture.spirv = Some(capture_spirv.ok_or_else(|| {
                    Error::FrameDump(
                        "selected private pipeline did not retain its actual SPIR-V".into(),
                    )
                })?);
            }
            timing.resource(pipeline, draw.count as u64);
            timing.advance("operation-bindings");
            let mut roots = [0; n::STAGE_COUNT];
            let mut uses = Vec::new();
            if let Some(capture) = &invocations {
                uses.push(capture.usage());
            }
            let mut images = Vec::new();
            let mut written = Vec::new();
            for stage in &stages {
                roots[stage.artifact.stage.native_index()] = stage.root;
                uses.extend_from_slice(&stage.uses);
                images.extend(stage.images.iter().map(|image| g::ImageBinding {
                    binding: image.binding,
                    element: image.element,
                    view: image.view,
                    sampler: image.sampler,
                    storage_write: image.storage_write,
                }));
                written.extend_from_slice(&stage.written);
                if let (Some(args), Some((buffer, offset, _))) = (indirect, stage.driver) {
                    self.gpu
                        .copy_buffer(args.buffer, args.offset + 16, buffer, offset + 0x644, 4)
                        .map_err(Error::Renderer)?;
                }
                if let Some(parameters) = mesh.and_then(|launch| launch.parameters) {
                    if matches!(stage.artifact.stage, n::Stage::Task | n::Stage::Mesh) {
                        self.gpu
                            .copy_buffer(
                                parameters.buffer,
                                parameters.offset + 12,
                                stage.state,
                                83 * 4,
                                4,
                            )
                            .map_err(Error::Renderer)?;
                    }
                    if let Some((buffer, offset, _)) = stage.driver {
                        self.gpu
                            .copy_buffer(
                                parameters.buffer,
                                parameters.offset,
                                buffer,
                                offset + 0x8e0,
                                12,
                            )
                            .map_err(Error::Renderer)?;
                        if stage.artifact.stage.nvn_index() == self.graphics.mesh_initial_stage {
                            self.gpu
                                .copy_buffer(
                                    parameters.buffer,
                                    parameters.offset + 12,
                                    buffer,
                                    offset + 0x8f0,
                                    4,
                                )
                                .map_err(Error::Renderer)?;
                        }
                    }
                }
            }
            self.buffer_operation_aliases(
                uses.iter()
                    .map(|usage| (usage.buffer, usage.offset, usage.size))
                    .chain(
                        vertices
                            .buffers
                            .iter()
                            .map(|buffer| (buffer.buffer, buffer.offset, buffer.size)),
                    )
                    .chain(
                        index
                            .iter()
                            .map(|buffer| (buffer.buffer, buffer.offset, buffer.size)),
                    )
                    .chain(indirect.iter().map(|args| (args.buffer, args.offset, 20))),
                &written,
            )?;
            self.refresh_gpu_texture_sources(runtime)?;
            timing.advance("render-state");
            let scissor = self.device_scissor(state, targets.area)?;
            let shading_rate = self.graphics_shading_rate_selected(runtime, state, palette)?;
            let packet = g::DrawPacket {
                shading_rate,
                pipeline,
                buffers: &[],
                images: &images,
                vertices: &vertices.buffers,
                index,
                colors: &targets.colors,
                depth: targets.depth,
                area: targets.area,
                viewport: self.device_viewport(viewport, targets.area),
                scissor,
                count: draw.count,
                instances: draw.instances,
                first: draw.first,
                vertex_offset: draw.base_vertex,
                first_instance: draw.first_instance,
                indirect,
            };
            let scene_composite = match fragment {
                Some(source)
                    if self.scene_stage(source)? == Some(n::ScenePostprocessStage::Composite) =>
                {
                    let depth = if let Some(current) = fixed_state.as_ref() {
                        current.depth
                    } else {
                        self.graphics_fixed_state(
                            state,
                            super::enums::topology(primitive)?,
                            targets.depth_format,
                            targets.stencil_format,
                            mesh.is_some(),
                        )?
                        .1
                    };
                    self.prepare_scene_composite(
                        runtime,
                        state,
                        fragment,
                        &stages,
                        &packet,
                        &depth,
                        &mut transients,
                    )?
                }
                _ => None,
            };
            if scene_composite.is_some() && mesh.is_some() {
                return Err(Error::Unsupported(
                    "scene composite cannot be a mesh launch".into(),
                ));
            }
            let audit = self.audit.begin(pipeline, || format!(
                "op=native-draw sources={:02x?} programs={:?} primitive={} count={} instances={} first={} base_vertex={} first_instance={} index={:?} indirect={indirect:?} area={:?} guest_viewport={viewport:?} viewport={:?} scissor={scissor:?} color_word={:#x} blend_constants={:?} channel_mask={:#x} discard={} color_formats={:?} depth_format={:?} stencil_format={:?} color_views={:?} output_masks={masks:x?} sample_mask={:#x} alpha_to_coverage={} blend_words={:x?} depth_word={:#x} polygon_word={:#x}",
                stages.iter().map(|stage| (stage.artifact.stage, stage.identity)).collect::<Vec<_>>(),
                state.programs, draw.primitive, draw.count, draw.instances, draw.first, draw.base_vertex,
                draw.first_instance, draw.index, targets.area, packet.viewport, state.color, state.blend_color,
                state.channel_mask, state.discard, targets.color_formats, targets.depth_format, targets.stencil_format,
                targets.colors.iter().map(|color| color.view).collect::<Vec<_>>(), state.sample_mask,
                state.alpha_to_coverage, state.blend, state.depth, state.polygon
            ));
            self.audit.bindings(&[], &images);
            self.audit_images(runtime, &images);
            let world_color =
                targets
                    .colors
                    .iter()
                    .zip(&targets.color_formats)
                    .find_map(|(target, &format)| {
                        (format == v::Format::B10G11R11_UFLOAT_PACK32)
                            .then_some(target.view)
                            .flatten()
                            .map(|view| (view, format))
                    });
            let world_depth = packet
                .depth
                .as_ref()
                .map(|target| (target.view, targets.depth_format));
            if let Some(source) = fragment {
                self.audit_world_prepare_draw(runtime, pipeline, source, world_color, world_depth)?;
            }
            self.audit_world_consumer(
                runtime,
                images.iter(),
                targets
                    .colors
                    .iter()
                    .filter_map(|target| target.view)
                    .chain(packet.depth.iter().map(|target| target.view)),
                || format!("native-draw pipeline={pipeline}"),
            )?;
            timing.advance("draw-record");
            let native_modes = (self.depth_minus_w, self.window_origin_upper);
            self.begin_visual_capture(
                runtime,
                &stages,
                &packet,
                &targets.color_formats,
                &targets.written,
                invocations,
                || {
                    format!(
                        "actual_native_modes depth_minus_w={} window_origin_upper={}\nactual_native_fixed_state={fixed_state:#x?}\nguest_state={state:#x?}\nvertex_bindings={:#?}\nvertex_attributes={:#?}",
                        native_modes.0, native_modes.1, vertices.bindings, vertices.attributes
                    )
                },
            )?;
            let launch_facts = Arc::new(super::super::storage_fault::GraphicsLaunch::new(
                &packet,
                draw.primitive,
                mesh.map(|launch| launch.dispatch),
            ));
            let scene_graph = self.snapshot_scene_operation(
                runtime,
                super::super::scene::Launch::Draw {
                    area: packet.area,
                    viewport: packet.viewport,
                    scissor: packet.scissor,
                },
                &stages,
                &images,
                &targets.written,
            );
            if let Some(launch) = mesh {
                self.gpu
                    .draw_mesh_native(
                        &g::MeshPacket {
                            graphics: packet,
                            dispatch: launch.dispatch,
                        },
                        &roots,
                        &uses,
                        fixed_state.as_ref(),
                    )
                    .map_err(Error::Renderer)?;
            } else {
                self.gpu
                    .draw_native(&packet, &roots, &uses, fixed_state.as_ref())
                    .map_err(Error::Renderer)?;
                if let Some(composite) = scene_composite {
                    self.guest_operation_recorded = true;
                    self.record_scene_composite(
                        runtime,
                        composite,
                        &packet,
                        fixed_state.as_ref(),
                        draw.primitive,
                    )?;
                }
            }
            self.audit.phase(audit, "native-draw-record", true);
            timing.advance("ownership-fault-tickets");
            self.complete_visual_capture_operation(pipeline, &targets.written)?;
            self.producer_native_sources = stages
                .iter()
                .map(|stage| (stage.artifact.stage, stage.identity))
                .collect();
            self.capture_native_pipeline(runtime, pipeline, &stages, &images, &targets.written);
            self.trace_scene_operation(scene_graph);
            self.record_buffer_writes(runtime, &written)?;
            let faults: Vec<_> = stages
                .iter()
                .map(|stage| {
                    let mut fault = stage.fault.clone();
                    fault.graphics_launch(launch_facts.clone());
                    fault
                })
                .collect();
            self.record_storage_fault_checks(runtime, &faults)?;
            self.audit_world_drawn(
                pipeline,
                world_color.map(|(view, _)| view),
                world_depth.map(|(view, _)| view),
            );
            for stage in &stages {
                for &attached in &stage.image_writes {
                    self.texture_written(runtime, attached)?;
                }
            }
            self.textures_written(runtime, &targets.written)?;
            self.finish_visual_operation_capture(runtime)?;
            self.note_draw_recorded(mesh.is_some(), pipeline, &stages);
            Ok(())
        })();
        timing.advance("transient-retirement");
        self.finish_immutable_input_operation(&mut transients)?;
        if !result
            .as_ref()
            .is_err_and(|error: &Error| error.renderer_failure())
        {
            for id in transients {
                self.gpu.destroy_buffer(id).map_err(Error::Renderer)?;
            }
        }
        result
    }
}

mod retained;
