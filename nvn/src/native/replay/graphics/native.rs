//! Direct original-Ampere graphics with original compiler resource ownership.
use super::super::native_shader::{self, Prepared};
use super::{Error, Executor, Runtime, draw::Draw, shading_rate, state::Snapshot, vertex};
use shader::native as n;
use std::sync::Arc;
use vk::graphics::{self as g, api as v};

mod indirect;
mod key;
mod pipeline;
pub(super) mod recipe;
mod resources;
mod sources;

#[derive(Clone, Copy)]
pub(super) struct MeshLaunch {
    pub(super) dispatch: g::MeshDispatch,
    /// GPU-converted {x,y,z,first}; never read back to patch stage parameters.
    pub(super) parameters: Option<g::IndirectBuffer>,
}

struct BoundSource {
    serial: u64,
    source: Arc<n::Source>,
}

impl Executor {
    pub(super) fn graphics_draw_native(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        draw: &Draw,
        indirect: Option<g::IndirectBuffer>,
        mesh: Option<MeshLaunch>,
    ) -> Result<(), Error> {
        let mut timing = super::super::phase_profile::Span::begin("native-draw", "sources-targets");
        let mut transients = Vec::new();
        let result = (|| {
            let sources = self.native_graphics_sources(runtime, state, mesh.is_some())?;
            self.prepare_native_graphics_resources(runtime, state, &sources)?;
            let targets = self.graphics_targets(runtime, state)?;
            let mut samples = None;
            for attached in &targets.written {
                let texture = runtime
                    .textures
                    .get(&attached.serial.value())
                    .ok_or(Error::Object(attached.serial.value()))?;
                let count = texture.desc.samples.max(1);
                if samples.is_some_and(|old| old != count) {
                    return Err(Error::Unsupported(
                        "native graphics attachments have different sample counts".into(),
                    ));
                }
                samples = Some(count);
            }
            let samples = samples.unwrap_or(1);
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
            let mut stages = Vec::new();
            for bound in &sources {
                let source = &bound.source;
                let info = source.info().map_err(|error| {
                    Error::Unsupported(format!("native graphics source: {error:?}"))
                })?;
                let mut spec = n::Specialization::default();
                if info.stage == n::Stage::TessControl {
                    spec.patch_vertices = state.patch_size;
                }
                if info.stage == n::Stage::TessEval {
                    spec.patch_vertices = sources
                        .iter()
                        .filter_map(|bound| bound.source.info().ok())
                        .find(|info| info.stage == n::Stage::TessControl)
                        .map_or(state.patch_size, |info| info.max_output_vertices);
                    return Err(Error::Unsupported(
                        "native tessellation evaluation requires SDK domain/spacing/output state; no inferred defaults".into(),
                    ));
                }
                if info.stage == n::Stage::Geometry {
                    spec.geometry_input = Some(match draw.primitive {
                        0 => n::GeometryInput::Points,
                        1 | 3 => n::GeometryInput::Lines,
                        4..=6 => n::GeometryInput::Triangles,
                        10 | 11 => n::GeometryInput::LinesAdjacency,
                        12 | 13 => n::GeometryInput::TrianglesAdjacency,
                        primitive => {
                            return Err(Error::Unsupported(format!(
                                "native geometry input topology {primitive} requires actual preceding-stage output state"
                            )));
                        }
                    });
                }
                if info.stage == n::Stage::Vertex {
                    for (location, &attribute) in state.attributes.iter().enumerate() {
                        let scalar = if attribute & 255 == 0 {
                            n::Scalar::Float
                        } else {
                            native_scalar(vertex::format(attribute & 255)?.1)
                        };
                        for component in 0..4 {
                            spec.inputs.push(n::Io {
                                location: location as u32,
                                component,
                                scalar,
                                flat: false,
                                per_primitive: false,
                            });
                        }
                    }
                }
                spec.fragment_outputs = targets
                    .color_formats
                    .iter()
                    .map(|&format| native_scalar(vertex::scalar(format)))
                    .collect();
                stages.push(self.prepare_native_shader(
                    runtime,
                    bound.serial,
                    source,
                    spec,
                    None,
                    &mut transients,
                )?);
            }
            timing.advance("vertex-index");
            let recipe = self.native_draw_recipes.get(&stages);
            let inputs = recipe.inputs.clone()?;
            let vertices =
                self.graphics_vertices_inputs(runtime, state, &inputs, &mut transients, None)?;
            let index = self.graphics_index(
                runtime,
                state,
                draw.index,
                draw.count,
                indirect,
                &mut transients,
                None,
            )?;
            let selected = recipe.selector;
            let shading = state.shading_rate.native(selected)?.0;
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
            let mut invocations = if pipeline::glyph_capture_selected(&stages) {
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
                &stages,
                &recipe,
                &targets.color_formats,
                targets.depth_format,
                targets.stencil_format,
                &vertices.bindings,
                &vertices.attributes,
                &masks,
                shading,
                mesh.is_some(),
                samples,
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
            let shading_rate = self.graphics_shading_rate_selected(runtime, state, selected)?;
            self.resolve_scene_for_draw(
                runtime,
                state,
                fragment,
                targets.area.extent,
                &mut images,
            )?;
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
            }
            self.audit.phase(audit, "native-draw-record", true);
            timing.advance("ownership-fault-tickets");
            self.complete_visual_capture_operation(pipeline, &targets.written)?;
            self.producer_native_sources = stages
                .iter()
                .map(|stage| (stage.artifact.stage, stage.identity))
                .collect();
            self.capture_native_pipeline(runtime, pipeline, &stages, &images, &targets.written);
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
            for stage in &stages {
                for &attached in &stage.image_writes {
                    self.texture_written(runtime, attached)?;
                }
            }
            self.textures_written(runtime, &targets.written)?;
            self.finish_visual_operation_capture(runtime)?;
            self.note_draw_recorded(mesh.is_some());
            self.scene_draw_complete();
            Ok(())
        })();
        timing.advance("transient-retirement");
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

fn native_scalar(scalar: shader::ScalarType) -> n::Scalar {
    match scalar {
        shader::ScalarType::Float => n::Scalar::Float,
        shader::ScalarType::Sint => n::Scalar::Sint,
        shader::ScalarType::Uint => n::Scalar::Uint,
    }
}
fn portable_scalar(scalar: n::Scalar) -> shader::ScalarType {
    match scalar {
        n::Scalar::Float => shader::ScalarType::Float,
        n::Scalar::Sint => shader::ScalarType::Sint,
        n::Scalar::Uint => shader::ScalarType::Uint,
    }
}
