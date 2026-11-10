use super::super::descriptors::ResolvedDescriptors;
use super::*;
use std::fmt;
use std::io::Write;

/// Empty on the hot path; strings and diagnostic I/O exist only on failure.
#[derive(Default)]
pub(in super::super) struct Validation {
    reasons: Vec<(Error, String)>,
    pub index_range: Option<(u64, u64)>,
    pub max_vertex: Option<u64>,
    pub descriptor_allocation: Option<(vk::DescriptorPool, vk::DescriptorSet)>,
}
impl Validation {
    pub fn require(&mut self, valid: bool, error: Error, reason: fmt::Arguments<'_>) {
        if !valid {
            self.reasons.push((error, reason.to_string()));
        }
    }
    pub fn result(&self) -> Result<(), Error> {
        self.reasons
            .first()
            .map_or(Ok(()), |(error, _)| Err(*error))
    }
}

pub(super) struct ResolvedDraw {
    pub colors: Vec<vk::RenderingAttachmentInfo<'static>>,
    pub depth: Option<vk::RenderingAttachmentInfo<'static>>,
    pub stencil: Option<vk::RenderingAttachmentInfo<'static>>,
    pub written: Vec<(u64, u32, u32, vk::ImageAspectFlags)>,
    pub descriptors: ResolvedDescriptors,
    pub set_layout: vk::DescriptorSetLayout,
    pub validation: Validation,
}

impl GameRenderer {
    pub(super) fn report_draw_failure(
        &self,
        packet: &DrawPacket<'_>,
        mesh: Option<MeshDispatch>,
        stage: &str,
        error: Error,
    ) {
        self.report_validated_draw_failure(packet, mesh, stage, error, &mut Validation::default());
    }

    pub(super) fn report_validated_draw_failure(
        &self,
        packet: &DrawPacket<'_>,
        mesh: Option<MeshDispatch>,
        stage: &str,
        error: Error,
        validation: &mut Validation,
    ) {
        let limits = unsafe {
            self.loaded
                .instance()
                .get_physical_device_properties(self.adapter.physical)
        }
        .limits;
        validation.require(false, error, format_args!("operation_failed stage={stage}"));
        self.log_draw_failure(packet, mesh, stage, error, validation, &limits);
    }

    pub(super) fn preflight_draw(
        &self,
        packet: &DrawPacket<'_>,
        mesh: Option<MeshDispatch>,
    ) -> Result<ResolvedDraw, Error> {
        let mut validation = Validation::default();
        let pipeline = self.graphics.pipelines.get(&packet.pipeline);
        validation.require(
            pipeline.is_some(),
            Error::Missing,
            format_args!("pipeline missing"),
        );
        if let Some(pipeline) = pipeline {
            validation.require(
                pipeline.mesh == mesh.is_some(),
                Error::Phase,
                format_args!("pipeline mesh_mode"),
            );
            validation.require(
                packet.colors.len() == pipeline.colors.len(),
                Error::Pipeline,
                format_args!(
                    "color_count packet={} pipeline={}",
                    packet.colors.len(),
                    pipeline.colors.len()
                ),
            );
        }
        validation.require(
            mesh.is_none() || (packet.vertices.is_empty() && packet.index.is_none()),
            Error::Phase,
            format_args!("mesh has_vertex_or_index_bindings"),
        );
        // These do not depend on a successfully resolved attachment.
        for (valid, reason) in [
            (packet.area.offset.x >= 0, "negative_x"),
            (packet.area.offset.y >= 0, "negative_y"),
            (packet.area.extent.width != 0, "zero_width"),
            (packet.area.extent.height != 0, "zero_height"),
        ] {
            validation.require(valid, Error::Memory, format_args!("area {reason}"));
        }

        let mut colors = Vec::new();
        let mut written = Vec::new();
        for (slot, target) in packet.colors.iter().enumerate() {
            let format = pipeline.and_then(|p| p.colors.get(slot)).copied();
            let Some(view_id) = target.view else {
                validation.require(
                    format.is_none_or(|f| f == vk::Format::UNDEFINED),
                    Error::Pipeline,
                    format_args!("color[{slot}] absent_view_for_format={format:?}"),
                );
                validation.require(
                    target.clear.is_none(),
                    Error::Pipeline,
                    format_args!("color[{slot}] clear_without_view"),
                );
                colors.push(
                    vk::RenderingAttachmentInfo::default()
                        .load_op(vk::AttachmentLoadOp::DONT_CARE)
                        .store_op(vk::AttachmentStoreOp::DONT_CARE),
                );
                continue;
            };
            if let Some(view) = self.validate_target(
                view_id,
                packet.area,
                vk::ImageUsageFlags::COLOR_ATTACHMENT,
                vk::ImageAspectFlags::COLOR,
                target.clear.is_some(),
                &mut validation,
            ) {
                validation.require(format.is_none_or(|f| view.format == f), Error::Pipeline, format_args!("color[{slot}] view={view_id:#x} format_mismatch expected={format:?} actual={:?}", view.format));
                validation.require(
                    view.aspect == vk::ImageAspectFlags::COLOR,
                    Error::Pipeline,
                    format_args!("color[{slot}] view={view_id:#x} non_color_aspect"),
                );
                for (previous, &(image, level, layer, _)) in written.iter().enumerate() {
                    validation.require((image, level, layer) != (view.image, view.base_level, view.base_layer), Error::Unsupported, format_args!("color[{slot}] duplicate_attachment previous_written={previous} image={:#x} level={} layer={}", view.image, view.base_level, view.base_layer));
                }
                written.push((
                    view.image,
                    view.base_level,
                    view.base_layer,
                    vk::ImageAspectFlags::COLOR,
                ));
                colors.push(
                    vk::RenderingAttachmentInfo::default()
                        .image_view(view.handle)
                        .image_layout(vk::ImageLayout::GENERAL)
                        .load_op(if target.clear.is_some() {
                            vk::AttachmentLoadOp::CLEAR
                        } else {
                            vk::AttachmentLoadOp::LOAD
                        })
                        .store_op(vk::AttachmentStoreOp::STORE)
                        .clear_value(vk::ClearValue {
                            color: vk::ClearColorValue {
                                float32: target.clear.unwrap_or_default(),
                            },
                        }),
                );
            }
        }
        let mut depth = None;
        let mut stencil = None;
        if let Some(target) = &packet.depth {
            let mut aspects = vk::ImageAspectFlags::empty();
            if let Some(pipeline) = pipeline {
                if pipeline.depth != vk::Format::UNDEFINED {
                    aspects |= vk::ImageAspectFlags::DEPTH;
                }
                if pipeline.stencil != vk::Format::UNDEFINED {
                    aspects |= vk::ImageAspectFlags::STENCIL;
                }
                validation.require(
                    !aspects.is_empty(),
                    Error::Pipeline,
                    format_args!("depth attachment_without_pipeline_depth_stencil"),
                );
            }
            if let Some((d, _)) = target.clear {
                validation.require(
                    d.is_finite() && (0.0..=1.0).contains(&d),
                    Error::Unsupported,
                    format_args!("depth clear_out_of_range value={d:?}"),
                );
            }
            if let Some(view) = self.validate_target(
                target.view,
                packet.area,
                vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
                aspects,
                target.clear.is_some(),
                &mut validation,
            ) {
                if let Some(pipeline) = pipeline {
                    for (format, aspect) in [
                        (pipeline.depth, vk::ImageAspectFlags::DEPTH),
                        (pipeline.stencil, vk::ImageAspectFlags::STENCIL),
                    ] {
                        if format != vk::Format::UNDEFINED {
                            validation.require(view.format == format, Error::Pipeline, format_args!("depth view={:#x} format_mismatch aspect={aspect:?} expected={format:?} actual={:?}", target.view, view.format));
                            validation.require(
                                view.aspect.contains(aspect),
                                Error::Pipeline,
                                format_args!(
                                    "depth view={:#x} missing_aspect={aspect:?}",
                                    target.view
                                ),
                            );
                        }
                    }
                }
                let (d, s) = target.clear.unwrap_or_default();
                let info = vk::RenderingAttachmentInfo::default()
                    .image_view(view.handle)
                    .image_layout(vk::ImageLayout::GENERAL)
                    .load_op(if target.clear.is_some() {
                        vk::AttachmentLoadOp::CLEAR
                    } else {
                        vk::AttachmentLoadOp::LOAD
                    })
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .clear_value(vk::ClearValue {
                        depth_stencil: vk::ClearDepthStencilValue {
                            depth: d,
                            stencil: s,
                        },
                    });
                if aspects.contains(vk::ImageAspectFlags::DEPTH) {
                    depth = Some(info);
                }
                if aspects.contains(vk::ImageAspectFlags::STENCIL) {
                    stencil = Some(info);
                }
                written.push((view.image, view.base_level, view.base_layer, aspects));
            }
        } else if let Some(pipeline) = pipeline {
            validation.require(
                pipeline.depth == vk::Format::UNDEFINED
                    && pipeline.stencil == vk::Format::UNDEFINED,
                Error::Missing,
                format_args!("depth_stencil attachment_missing"),
            );
        }

        let limits = unsafe {
            self.loaded
                .instance()
                .get_physical_device_properties(self.adapter.physical)
        }
        .limits;
        let v = packet.viewport;
        for (value, name) in [
            (v.x, "x"),
            (v.y, "y"),
            (v.width, "width"),
            (v.height, "height"),
            (v.min_depth, "min_depth"),
            (v.max_depth, "max_depth"),
        ] {
            validation.require(
                value.is_finite(),
                Error::Unsupported,
                format_args!("viewport {name} non_finite value={value:?}"),
            );
        }
        for (valid, reason) in [
            (v.width > 0.0, "width_nonpositive"),
            (v.height != 0.0, "height_zero"),
            (
                v.width <= limits.max_viewport_dimensions[0] as f32,
                "width_limit",
            ),
            (
                v.height.abs() <= limits.max_viewport_dimensions[1] as f32,
                "height_limit",
            ),
            (v.x >= limits.viewport_bounds_range[0], "x_min_bound"),
            (
                v.x + v.width <= limits.viewport_bounds_range[1],
                "x_max_bound",
            ),
            (
                v.y.min(v.y + v.height) >= limits.viewport_bounds_range[0],
                "y_min_bound",
            ),
            (
                v.y.max(v.y + v.height) <= limits.viewport_bounds_range[1],
                "y_max_bound",
            ),
            ((0.0..=1.0).contains(&v.min_depth), "min_depth_range"),
            ((0.0..=1.0).contains(&v.max_depth), "max_depth_range"),
            (
                packet.area.extent.width <= limits.max_framebuffer_width,
                "framebuffer_width_limit",
            ),
            (
                packet.area.extent.height <= limits.max_framebuffer_height,
                "framebuffer_height_limit",
            ),
            (packet.scissor.offset.x >= 0, "scissor_negative_x"),
            (packet.scissor.offset.y >= 0, "scissor_negative_y"),
            (
                (packet.scissor.offset.x as u32)
                    .checked_add(packet.scissor.extent.width)
                    .is_some_and(|n| n <= i32::MAX as u32),
                "scissor_x_end",
            ),
            (
                (packet.scissor.offset.y as u32)
                    .checked_add(packet.scissor.extent.height)
                    .is_some_and(|n| n <= i32::MAX as u32),
                "scissor_y_end",
            ),
        ] {
            validation.require(valid, Error::Unsupported, format_args!("raster {reason}"));
        }
        if mesh.is_none() {
            self.validate_vertices(packet, &mut validation);
        }

        // Preserve the owning resolver's conservative whole-image feedback rule.
        // Report actual subresources below rather than imply a finer overlap test.
        if let Some(pipeline) = pipeline {
            for bound in packet.images {
                if pipeline
                    .bindings
                    .iter()
                    .any(|b| b.binding == bound.binding && b.kind == vk::DescriptorType::SAMPLER)
                {
                    continue;
                }
                if let Some(view) = self.graphics.views.get(&bound.view) {
                    for (slot, target) in packet.colors.iter().enumerate() {
                        if let Some(target_view) =
                            target.view.and_then(|id| self.graphics.views.get(&id))
                        {
                            validation.require(target_view.image != view.image, Error::Unsupported, format_args!("descriptor binding={} element={} view={:#x} attachment_feedback color[{slot}] view={:?} image={:#x} rule=whole_image", bound.binding, bound.element, bound.view, target.view, view.image));
                        }
                    }
                    if let Some(target_view) = packet
                        .depth
                        .as_ref()
                        .and_then(|d| self.graphics.views.get(&d.view))
                    {
                        validation.require(target_view.image != view.image, Error::Unsupported, format_args!("descriptor binding={} element={} view={:#x} attachment_feedback depth image={:#x} rule=whole_image", bound.binding, bound.element, bound.view, view.image));
                    }
                } else {
                    validation.require(
                        false,
                        Error::Missing,
                        format_args!(
                            "feedback descriptor binding={} element={} view={:#x} missing",
                            bound.binding, bound.element, bound.view
                        ),
                    );
                }
            }
        }
        let descriptors = if let Some(pipeline) = pipeline {
            Some(self.validate_descriptors(
                &pipeline.bindings,
                packet.buffers,
                packet.images,
                &limits,
                &mut validation,
            ))
        } else {
            // Without declared kinds, buffer ranges and supplied sampler IDs
            // remain knowable; view requirements do not (SAMPLER has no view).
            for bound in packet.buffers {
                self.validate_buffer_descriptor(None, bound, &limits, &mut validation);
            }
            for bound in packet.images {
                self.validate_bound_sampler(bound, &mut validation);
            }
            None
        };
        if let Err(error) = validation.result() {
            self.log_draw_failure(packet, mesh, "preflight", error, &validation, &limits);
            return Err(error);
        }
        Ok(ResolvedDraw {
            colors,
            depth,
            stencil,
            written,
            descriptors: descriptors.ok_or(Error::Missing)?,
            set_layout: pipeline.ok_or(Error::Missing)?.set_layout,
            validation,
        })
    }

    /// Failure only. No guest byte dumps, inferred frame number, or tiny budget
    /// that can hide the responsible resource. stderr stays private to the run.
    pub(super) fn log_draw_failure(
        &self,
        packet: &DrawPacket<'_>,
        mesh: Option<MeshDispatch>,
        stage: &str,
        error: Error,
        validation: &Validation,
        limits: &vk::PhysicalDeviceLimits,
    ) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stderr = std::io::stderr();
        let mut out = stderr.lock();
        macro_rules! emit {
            ($($arg:tt)*) => { let _ = writeln!(out, "vk.draw_failure id={} {}", id, format_args!($($arg)*)); };
        }
        let operation = if mesh.is_some() {
            "DRAW_MESH"
        } else if packet.index.is_some() {
            "DRAW_IDX"
        } else {
            "DRAW"
        };
        emit!(
            "begin version=1 operation={operation} stage={stage} error={error:?} pipeline={:#x} reasons={} correlation=caller_queue_submit_command_error_follows",
            packet.pipeline,
            validation.reasons.len()
        );
        emit!(
            "packet area={:?} viewport={:?} scissor={:?} count={} instances={} first={} vertex_offset={} first_instance={} colors={} vertices={} buffers={} images={} mesh={}",
            packet.area,
            packet.viewport,
            packet.scissor,
            packet.count,
            packet.instances,
            packet.first,
            packet.vertex_offset,
            packet.first_instance,
            packet.colors.len(),
            packet.vertices.len(),
            packet.buffers.len(),
            packet.images.len(),
            mesh.is_some()
        );
        if let Some(mesh) = mesh {
            match mesh {
                MeshDispatch::Direct(groups) => {
                    emit!("mesh direct groups={groups:?}");
                }
                MeshDispatch::Indirect {
                    buffer,
                    offset,
                    count,
                    stride,
                } => {
                    emit!(
                        "mesh indirect buffer={buffer:#x} offset={offset} count={count} stride={stride}"
                    );
                    self.log_draw_buffer(&mut out, id, "mesh", buffer);
                }
                MeshDispatch::IndirectCount {
                    buffer,
                    offset,
                    count_buffer,
                    count_offset,
                    max_count,
                    stride,
                } => {
                    emit!(
                        "mesh indirect_count buffer={buffer:#x} offset={offset} count_buffer={count_buffer:#x} count_offset={count_offset} max_count={max_count} stride={stride}"
                    );
                    self.log_draw_buffer(&mut out, id, "mesh", buffer);
                    self.log_draw_buffer(&mut out, id, "mesh_count", count_buffer);
                }
            }
        }
        emit!(
            "gpu physical={:?} device={:?} faulted={} limits={limits:?}",
            self.adapter.physical,
            self.logical.device.handle(),
            self.is_faulted()
        );
        emit!(
            "gpu queue={:?} queue_family={} command_pool={:?} command_buffer={:?} timeline_semaphore={:?} last_reserved_timeline_value={} descriptor_allocation_pool_set={:?} descriptor_pool_retained_after_fault={}",
            self.logical.queue,
            self.logical.family,
            self.logical.pool,
            self.command,
            self.timeline.semaphore,
            self.timeline
                .signaled
                .load(std::sync::atomic::Ordering::Relaxed),
            validation.descriptor_allocation,
            self.is_faulted() && validation.descriptor_allocation.is_some()
        );
        for (n, (kind, reason)) in validation.reasons.iter().enumerate() {
            emit!("reason[{n}] error={kind:?} {reason}");
        }
        if let Some(pipeline) = self.graphics.pipelines.get(&packet.pipeline) {
            emit!(
                "pipeline handle={:?} layout={:?} set_layout={:?} mesh={} task={} restart={} colors={:?} depth={:?} stencil={:?}",
                pipeline.handle,
                pipeline.layout,
                pipeline.set_layout,
                pipeline.mesh,
                pipeline.task,
                pipeline.restart,
                pipeline.colors,
                pipeline.depth,
                pipeline.stencil
            );
            for (n, b) in pipeline.vertex_bindings.iter().enumerate() {
                emit!("pipeline.vertex[{n}] {b:?}");
            }
            for (n, a) in pipeline.attributes.iter().enumerate() {
                emit!("pipeline.attribute[{n}] {a:?}");
            }
            for (n, b) in pipeline.bindings.iter().enumerate() {
                emit!(
                    "pipeline.descriptor[{n}] binding={} kind={:?} count={} stages={:?}",
                    b.binding,
                    b.kind,
                    b.count,
                    b.stages
                );
            }
        } else {
            emit!(
                "pipeline missing dependent_checks=attachment_formats,descriptor_kinds,vertex_layout,index_restart"
            );
        }
        emit!(
            "index inspected_range={:?} max_resolved_vertex={:?} raw_bytes=omitted",
            validation.index_range,
            validation.max_vertex
        );
        if let Some(index) = &packet.index {
            emit!(
                "index buffer={:#x} offset={} kind={:?}",
                index.buffer,
                index.offset,
                index.kind
            );
            self.log_draw_buffer(&mut out, id, "index", index.buffer);
        }
        for (n, vertex) in packet.vertices.iter().enumerate() {
            emit!(
                "vertex[{n}] binding={} buffer={:#x} offset={}",
                vertex.binding,
                vertex.buffer,
                vertex.offset
            );
            self.log_draw_buffer(&mut out, id, "vertex", vertex.buffer);
        }
        for (n, target) in packet.colors.iter().enumerate() {
            emit!("color[{n}] view={:?} clear={:?}", target.view, target.clear);
            if let Some(view) = target.view {
                self.log_draw_view(&mut out, id, "color", view);
            }
        }
        if let Some(target) = &packet.depth {
            emit!("depth view={:#x} clear={:?}", target.view, target.clear);
            self.log_draw_view(&mut out, id, "depth", target.view);
        } else {
            emit!("depth absent");
        }
        for (n, bound) in packet.buffers.iter().enumerate() {
            emit!("buffer_descriptor[{n}] {bound:?}");
            self.log_draw_buffer(&mut out, id, "descriptor", bound.buffer);
        }
        for (n, bound) in packet.images.iter().enumerate() {
            emit!(
                "image_descriptor[{n}] binding={} element={} view={:#x} sampler={:?}",
                bound.binding,
                bound.element,
                bound.view,
                bound.sampler
            );
            self.log_draw_view(&mut out, id, "descriptor", bound.view);
            if let Some(sampler) = bound.sampler {
                emit!(
                    "sampler id={sampler:#x} handle={:?}",
                    self.graphics.samplers.get(&sampler)
                );
            }
        }
        emit!("end error={error:?} byte_payloads=omitted metadata_truncated=false");
    }

    fn log_draw_buffer(&self, out: &mut impl Write, diagnostic: u64, role: &str, id: u64) {
        if let Some(buffer) = self.buffers.get(&id) {
            let _ = writeln!(
                out,
                "vk.draw_failure id={diagnostic} buffer role={role} id={id:#x} handle={:?} memory={:?} size={}",
                buffer.buffer, buffer.memory, buffer.size
            );
        } else {
            let _ = writeln!(
                out,
                "vk.draw_failure id={diagnostic} buffer role={role} id={id:#x} missing"
            );
        }
    }

    fn log_draw_view(&self, out: &mut impl Write, diagnostic: u64, role: &str, id: u64) {
        let Some(view) = self.graphics.views.get(&id) else {
            let _ = writeln!(
                out,
                "vk.draw_failure id={diagnostic} view role={role} id={id:#x} missing"
            );
            return;
        };
        let _ = writeln!(
            out,
            "vk.draw_failure id={diagnostic} view role={role} id={id:#x} handle={:?} image={:#x} format={:?} aspect={:?} usage={:?} base_level={} levels={} base_layer={} layers={} depth_slice={}",
            view.handle,
            view.image,
            view.format,
            view.aspect,
            view.usage,
            view.base_level,
            view.levels,
            view.base_layer,
            view.layers,
            view.depth_slice
        );
        let Some(image) = self.graphics.images.get(&view.image) else {
            let _ = writeln!(
                out,
                "vk.draw_failure id={diagnostic} image id={:#x} missing",
                view.image
            );
            return;
        };
        let _ = writeln!(
            out,
            "vk.draw_failure id={diagnostic} image id={:#x} handle={:?} memory={:?} format={:?} extent={:?} levels={} layers={} aspect={:?} usage={:?} kind={:?} cube={} view_formats={:?}",
            view.image,
            image.handle,
            image.memory,
            image.format,
            image.extent,
            image.levels,
            image.layers,
            image.aspect,
            image.usage,
            image.kind,
            image.cube,
            image.view_formats
        );
        for layer in view.base_layer..view.base_layer + view.layers {
            let initialization_layer = if view.depth_slice { 0 } else { layer };
            for level in view.base_level..view.base_level + view.levels {
                let _ = writeln!(
                    out,
                    "vk.draw_failure id={diagnostic} image id={:#x} layer={layer} level={level} extent={}x{}x{} initialized={:?}",
                    view.image,
                    (image.extent.width >> level).max(1),
                    (image.extent.height >> level).max(1),
                    (image.extent.depth >> level).max(1),
                    image.initialized.get(
                        (u64::from(initialization_layer) * u64::from(image.levels)
                            + u64::from(level)) as usize
                    )
                );
            }
        }
    }
}
