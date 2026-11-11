use super::super::Range;
use super::{Error, Executor, Runtime, enums};
use crate::record::{Body, CounterCompare};
use vk::graphics::{self as g, api as v};

#[derive(Debug)]
pub(super) struct Draw {
    pub(super) primitive: i32,
    pub(super) count: u32,
    pub(super) instances: u32,
    pub(super) first: u32,
    pub(super) base_vertex: i32,
    pub(super) first_instance: u32,
    pub(super) index: Option<(u64, i32)>,
}
fn nonnegative(value: i32) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::Argument)
}
impl Executor {
    pub(super) fn draw_graphics(&mut self, runtime: &Runtime, body: &Body) -> Result<(), Error> {
        let mut phase = "decode-draw";
        let mut stage = None;
        let result = self.draw_graphics_inner(runtime, body, &mut phase, &mut stage);
        if let Err(error) = &result {
            self.graphics_failure(runtime, body, phase, stage, error);
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn graphics_index(
        &mut self,
        runtime: &Runtime,
        state: &super::state::Snapshot,
        index: Option<(u64, i32)>,
        count: u32,
        indirect: Option<g::IndirectBuffer>,
        transients: &mut Vec<u64>,
        readonly: Option<&shader::TranslatedShader>,
    ) -> Result<Option<g::IndexBuffer>, Error> {
        Ok(if let Some((address, kind)) = index {
            let (mut ty, stride) = enums::index(kind)?;
            if state.restart.is_some_and(|restart| {
                restart
                    != match stride {
                        1 => 255,
                        2 => 65535,
                        _ => u32::MAX,
                    }
            }) {
                return Err(Error::Unsupported(
                    "NVN custom primitive restart index".into(),
                ));
            }
            // Without a CPU argument decode, publish the contiguous mapped
            // tail. firstIndex remains relative to this original binding.
            let size = if indirect.is_some() {
                0
            } else {
                u64::from(count)
                    .checked_mul(stride)
                    .ok_or(Error::Argument)?
            };
            let (buffer, offset, size) = if stride == 1 && !self.gpu.supports_uint8_indices() {
                if let Some(error) = runtime.captured_storage_failure(Range { address, size })? {
                    return Err(error.context("queued UINT8 index input before widening"));
                }
                ty = v::IndexType::UINT16;
                self.materialize_texture_address(runtime, address, size)?;
                let bytes = runtime
                    .uniform_read(address, usize::try_from(size).map_err(|_| Error::Argument)?)?;
                let expanded: Vec<_> = bytes
                    .iter()
                    .flat_map(|&b| {
                        if b == 255 && state.restart.is_some() {
                            u16::MAX.to_le_bytes()
                        } else {
                            u16::from(b).to_le_bytes()
                        }
                    })
                    .collect();
                self.transient(&expanded, transients)?
            } else {
                // Preserve GPU-produced indices and their dependencies through
                // the same resident buffer path as uint16/uint32 indices.
                // UINT8 uses 0xff restart directly; only widening remaps it.
                self.fixed_buffer_input(runtime, Range { address, size }, transients, readonly)?
            };
            Some(g::IndexBuffer {
                buffer,
                offset,
                size,
                kind: ty,
            })
        } else {
            None
        })
    }

    fn draw_graphics_inner(
        &mut self,
        runtime: &Runtime,
        body: &Body,
        phase: &mut &'static str,
        stage_index: &mut Option<usize>,
    ) -> Result<(), Error> {
        let mut timing = super::super::phase_profile::Span::begin("draw", "decode-draw");
        let cpu_started = self.audit.readback_start();
        let mut indirect = None;
        let draw = match body {
            Body::Draw(d) => Draw {
                primitive: d.primitive,
                count: nonnegative(d.count)?,
                instances: nonnegative(d.instances)?.max(1),
                first: nonnegative(d.first)?,
                base_vertex: 0,
                first_instance: nonnegative(d.base_instance)?,
                index: None,
            },
            Body::DrawIdx(d) => Draw {
                primitive: d.primitive,
                count: nonnegative(d.count)?,
                instances: nonnegative(d.instances)?.max(1),
                first: 0,
                base_vertex: d.base_vertex,
                first_instance: nonnegative(d.base_instance)?,
                index: Some((d.index_buffer.value(), d.index_type)),
            },
            Body::DrawIdxInd(d) => {
                let (_, stride) = enums::index(d.index_type)?;
                let index_span = runtime.gpu_contiguous(d.index_buffer.value())?;
                let reason = if !self.gpu.supports_indirect_first_instance() {
                    Some("drawIndirectFirstInstance-unavailable")
                } else if stride == 1 && !self.gpu.supports_uint8_indices() {
                    Some("uint8-needs-CPU-widening")
                } else if index_span.offset % stride != 0 || index_span.size < stride {
                    Some("incompatible-index-mapping")
                } else {
                    indirect = self.indirect_arguments(runtime, d.indirect.value(), 20)?;
                    indirect
                        .is_none()
                        .then_some("unaligned-or-noncontiguous-arguments")
                };
                if let Some(reason) = reason {
                    super::super::indirect::report("draw", false, reason);
                } else {
                    super::super::indirect::report("draw", true, "resident-arguments");
                }
                if indirect.is_some() {
                    Draw {
                        primitive: d.primitive,
                        // Host placeholders only; the hardware consumes all five words.
                        count: 1,
                        instances: 1,
                        first: 0,
                        base_vertex: 0,
                        first_instance: 0,
                        index: Some((d.index_buffer.value(), d.index_type)),
                    }
                } else {
                    self.materialize_texture_address(runtime, d.indirect.value(), 20)?;
                    let bytes = runtime.gpu_read(d.indirect.value(), 20)?;
                    let u = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
                    let (_, stride) = enums::index(d.index_type)?;
                    Draw {
                        primitive: d.primitive,
                        count: u(0),
                        instances: u(4),
                        first: 0,
                        base_vertex: u(12) as i32,
                        first_instance: u(16),
                        index: Some((
                            d.index_buffer
                                .value()
                                .checked_add(u64::from(u(8)) * stride)
                                .ok_or(Error::Argument)?,
                            d.index_type,
                        )),
                    }
                }
            }
            _ => return Err(Error::Argument),
        };
        if draw.count == 0 || draw.instances == 0 {
            return Ok(());
        }
        let state = self.graphics.snapshot.clone();
        self.graphics.base_instance = draw.first_instance;
        if !state.render {
            return Ok(());
        }
        if let Some(condition) = state.condition {
            timing.mark(phase, "conditional-render-read");
            self.materialize_texture_address(runtime, condition.address.value(), 24)?;
            let a = runtime.gpu_read(condition.address.value(), 8)?;
            let b = runtime.gpu_read(
                condition
                    .address
                    .value()
                    .checked_add(16)
                    .ok_or(Error::Argument)?,
                8,
            )?;
            let enabled = match condition.compare {
                CounterCompare::Equal => a == b,
                CounterCompare::NotEqual => a != b,
            };
            if !enabled {
                return Ok(());
            }
        }
        if state.restart.is_some() && draw.index.is_none() {
            timing.mark(phase, "nonindexed-primitive-restart");
            return Err(Error::Unsupported(
                "NVN nonindexed primitive restart".into(),
            ));
        }
        if self.graphics_has_native(runtime, &state)? {
            return self.graphics_draw_native(runtime, &state, &draw, indirect, None);
        }
        let mut transients = Vec::new();
        let result = (|| {
            timing.mark(phase, "render-targets");
            let targets = self.graphics_targets(runtime, &state)?;
            let audit_depth_view = targets.depth.as_ref().map(|d| d.view);
            let default = crate::record::Viewport {
                x: 0.,
                y: 0.,
                width: targets.area.extent.width as f32,
                height: targets.area.extent.height as f32,
                near: state.depth_range[0],
                far: state.depth_range[1],
            };
            let viewport = state.viewport.unwrap_or(default);
            self.viewport_size = [viewport.width, viewport.height];
            self.point_size = state.point_size;
            timing.mark(phase, "shader-translation-preflight");
            let shaders = self.graphics_shaders(runtime, &state, &targets.color_formats)?;
            let readonly_fetch = shaders.stages.iter().all(|stage| {
                stage.shader.images.is_empty()
                    && stage.shader.storage_buffers.iter().all(|resource| {
                        resource.flags & shader::SSBO_WRITTEN == 0
                            || super::super::storage_fault::is_buffer(resource)
                    })
            });
            timing.mark(phase, "vertex-resources");
            let vertices = self.graphics_vertices(
                runtime,
                &state,
                &shaders.stages[0].shader,
                &mut transients,
                readonly_fetch,
            )?;
            timing.mark(phase, "graphics-pipeline");
            let pipeline =
                self.graphics_pipeline(&state, draw.primitive, &shaders, &targets, &vertices)?;
            let mut buffers = Vec::new();
            let mut images = Vec::new();
            let mut written = Vec::new();
            let mut storage_faults = Vec::new();
            let mut support = None;
            for stage in &shaders.stages {
                *stage_index = Some(super::super::descriptors::nvn_stage(stage.shader.stage));
                timing.mark(phase, "buffer-descriptors");
                let (mut stage_buffers, stage_written, stage_fault) = self
                    .descriptors(
                        runtime,
                        &stage.shader,
                        &stage.control,
                        &stage.code,
                        &mut transients,
                    )
                    .map_err(|error| {
                        if error.replay_dependency().is_none() {
                            super::diagnostic::shader_resources(
                                &stage.shader,
                                stage.binding_offset,
                            );
                        }
                        error
                    })?;
                for binding in stage_buffers.drain(..) {
                    // Guest shaders read baseInstance from slot-0 driver bank,
                    // not just Vulkan's instance fetch. Patch the immutable UBO
                    // in queue order; never read GPU-produced arguments on CPU.
                    if let Some(args) = indirect {
                        if stage
                            .shader
                            .uniform_buffers
                            .iter()
                            .any(|r| r.slot == 0 && u32::from(r.binding) == binding.binding)
                            && binding.element == 0
                        {
                            self.gpu
                                .copy_buffer(
                                    args.buffer,
                                    args.offset + 16,
                                    binding.buffer,
                                    binding.offset + 0x644,
                                    4,
                                )
                                .map_err(Error::Renderer)?;
                        }
                    }
                    if binding.binding == 0 {
                        support = Some(binding);
                    } else {
                        let mut binding = binding;
                        binding.binding += stage.binding_offset;
                        buffers.push(binding);
                    }
                }
                timing.mark(phase, "image-descriptors");
                let mut stage_images =
                    self.image_bindings(runtime, &stage.shader)
                        .map_err(|error| {
                            if error.replay_dependency().is_none() {
                                super::diagnostic::shader_resources(
                                    &stage.shader,
                                    stage.binding_offset,
                                );
                            }
                            error
                        })?;
                for binding in &mut stage_images {
                    binding.binding += stage.binding_offset;
                }
                images.extend(stage_images);
                written.extend(stage_written);
                storage_faults.extend(stage_fault);
            }
            *stage_index = None;
            timing.mark(phase, "support-descriptor");
            buffers.push(support.ok_or(Error::Argument)?);
            timing.mark(phase, "index-resource");
            let index = self.graphics_index(
                runtime,
                &state,
                draw.index,
                draw.count,
                indirect,
                &mut transients,
                readonly_fetch.then_some(shaders.stages[0].shader.as_ref()),
            )?;
            timing.mark(phase, "device-scissor");
            self.buffer_operation_aliases(
                buffers
                    .iter()
                    .map(|b| (b.buffer, b.offset, b.size))
                    .chain(
                        vertices
                            .buffers
                            .iter()
                            .map(|b| (b.buffer, b.offset, b.size)),
                    )
                    .chain(index.iter().map(|b| (b.buffer, b.offset, b.size)))
                    .chain(indirect.iter().map(|a| (a.buffer, a.offset, 20))),
                &written,
            )?;
            let scissor = self.device_scissor(&state, targets.area)?;
            timing.mark(phase, "draw-input-audit");
            let audit = self.audit.begin(pipeline, || format!("op=draw programs={:?} primitive={} count={} instances={} first={} base_vertex={} first_instance={} index={:?} indirect={indirect:?} area={:?} viewport={viewport:?} scissor={scissor:?} channel_mask={:#x} discard={} color_formats={:?} depth_format={:?} stencil_format={:?} color_views={:?} sample_mask={:#x} alpha_to_coverage={} blend_words={:x?} depth_word={:#x} polygon_word={:#x}", state.programs, draw.primitive, draw.count, draw.instances, draw.first, draw.base_vertex, draw.first_instance, draw.index, targets.area, state.channel_mask, state.discard,targets.color_formats,targets.depth_format,targets.stencil_format,targets.colors.iter().map(|c|c.view).collect::<Vec<_>>(),state.sample_mask,state.alpha_to_coverage,state.blend,state.depth,state.polygon));
            self.audit.bindings(&buffers, &images);
            self.audit_images(runtime, &images);
            if self.audit.enabled() {
                for vertex in &vertices.buffers {
                    let Some(range) = state.vertices.get(vertex.binding as usize) else {
                        // Replay's fixed default attribute uses transient binding 16.
                        continue;
                    };
                    self.audit_buffer_input(
                        runtime,
                        &format!(
                            "vertex-binding-{}-gpu-{}-offset-{}-stream-{:?}",
                            vertex.binding,
                            vertex.buffer,
                            vertex.offset,
                            state.streams[vertex.binding as usize]
                        ),
                        range.address.value(),
                        range.size,
                    );
                }
                if let Some((address, kind)) = draw.index {
                    let (_, stride) = enums::index(kind)?;
                    self.audit_buffer_input(
                        runtime,
                        "index",
                        address,
                        u64::from(draw.count) * stride,
                    );
                }
            }
            for stage in &shaders.stages {
                let index = super::super::descriptors::nvn_stage(stage.shader.stage);
                self.audit_shader(
                    runtime,
                    state.programs[index].unwrap_or(0),
                    &stage.shader,
                    &stage.control,
                    &stage.code,
                );
                self.audit_world_prepare_draw(
                    runtime,
                    pipeline,
                    &stage.shader,
                    &stage.control,
                    &stage.code,
                    targets
                        .colors
                        .first()
                        .and_then(|c| c.view)
                        .zip(targets.color_formats.first().copied()),
                    audit_depth_view.map(|view| (view, targets.depth_format)),
                )?;
            }
            self.audit_world_consumer(
                runtime,
                images.iter().filter(|image| {
                    shaders.declared.iter().any(|b| {
                        b.binding == image.binding
                            && matches!(
                                b.kind,
                                v::DescriptorType::SAMPLED_IMAGE
                                    | v::DescriptorType::COMBINED_IMAGE_SAMPLER
                            )
                    })
                }),
                targets.colors.iter().filter_map(|c| c.view),
                || {
                    format!(
                        "graphics pipeline={pipeline} shaders={:?}",
                        shaders
                            .stages
                            .iter()
                            .map(|s| s.shader.cache_key)
                            .collect::<Vec<_>>()
                    )
                },
            )?;
            if !self.reported_draw {
                eprintln!(
                    "nvn: first graphics draw submit pipeline={pipeline}, count={}, instances={}, indirect={indirect:?}",
                    draw.count, draw.instances
                );
            }
            let physical = self.audit.readback_start();
            timing.mark(phase, "physical-draw");
            let shading_rate = self.graphics_shading_rate(runtime, &state, &shaders)?;
            for &attached in &targets.written {
                self.bindless_image_write(runtime, attached)?;
            }
            self.validate_bindless_writes(&written)?;
            let drawn = self
                .gpu
                .draw(&g::DrawPacket {
                    shading_rate,
                    indirect,
                    pipeline,
                    buffers: &buffers,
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
                })
                .map_err(Error::Renderer);
            self.audit
                .phase(audit.and(physical), "draw-record", drawn.is_ok());
            drawn?;
            self.audit_world_drawn(
                pipeline,
                targets.colors.first().and_then(|c| c.view),
                audit_depth_view,
            );
            let readback = self.audit.readback_start();
            timing.mark(phase, "buffer-writeback");
            self.retain_bindless();
            self.record_buffer_writes(runtime, &written)?;
            timing.mark(phase, "storage-access-check");
            self.record_storage_fault_checks(runtime, &storage_faults)?;
            if self.audit.enabled() {
                self.complete_gpu_prefix(runtime)?;
            }
            self.audit_written_buffers(runtime, &written);
            for stage in &shaders.stages {
                timing.mark(phase, "storage-image-writeback");
                *stage_index = Some(super::super::descriptors::nvn_stage(stage.shader.stage));
                self.image_written(runtime, &stage.shader)?;
            }
            *stage_index = None;
            timing.mark(phase, "attachment-writeback");
            self.textures_written(runtime, &targets.written)
                .map_err(|error| {
                    eprintln!(
                        "nvn.draw_failure writeback_attachments={:?} error={error:?}",
                        targets.written
                    );
                    error
                })?;
            self.audit
                .phase(audit.and(readback), "writeback-including-textures", true);
            self.audit.phase(
                audit.and(cpu_started),
                "cpu-operation-total-including-preparation",
                true,
            );
            Ok(())
        })();
        if result
            .as_ref()
            .is_err_and(|error: &Error| error.replay_dependency().is_none())
        {
            eprintln!("nvn.draw_failure decoded_draw={draw:?}");
        }
        timing.advance("transient-retirement");
        if !result
            .as_ref()
            .is_err_and(|error: &Error| error.renderer_failure())
        {
            for id in transients {
                if let Err(error) = self.gpu.destroy_buffer(id) {
                    eprintln!(
                        "nvn.draw_failure cleanup_buffer={id} prior_result={result:?} error={error:?}"
                    );
                    timing.mark(phase, "transient-buffer-cleanup");
                    return Err(Error::Renderer(error));
                }
            }
        }
        if result.is_ok() {
            self.note_draw_recorded(false);
        }
        result
    }
}

pub(super) fn scissor(state: &super::state::Snapshot, area: v::Rect2D) -> Result<v::Rect2D, Error> {
    let Some(scissor) = state.scissor else {
        return Ok(area);
    };
    if scissor.width < 0 || scissor.height < 0 {
        return Err(Error::Argument);
    }
    let x = i64::from(scissor.x).clamp(0, i64::from(area.extent.width));
    let y = i64::from(scissor.y).clamp(0, i64::from(area.extent.height));
    let right =
        (i64::from(scissor.x) + i64::from(scissor.width)).clamp(x, i64::from(area.extent.width));
    let bottom =
        (i64::from(scissor.y) + i64::from(scissor.height)).clamp(y, i64::from(area.extent.height));
    Ok(v::Rect2D {
        offset: v::Offset2D {
            x: x as i32,
            y: y as i32,
        },
        extent: v::Extent2D {
            width: (right - x) as u32,
            height: (bottom - y) as u32,
        },
    })
}
