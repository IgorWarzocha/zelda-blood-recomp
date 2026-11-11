use super::*;
use std::io::Write;

impl GameRenderer {
    pub(in super::super) fn report_draw_failure(
        &self,
        packet: &DrawPacket<'_>,
        mesh: Option<MeshDispatch>,
        stage: &str,
        error: Error,
    ) {
        self.report_validated_draw_failure(packet, mesh, stage, error, &mut Validation::default());
    }

    pub(in super::super) fn report_validated_draw_failure(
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

    /// Failure only. No guest byte dumps, inferred frame number, or tiny budget
    /// that can hide the responsible resource. stderr stays private to the run.
    pub(in super::super) fn log_draw_failure(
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
            self.submissions
                .recording
                .as_ref()
                .map(|batch| batch.command),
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
                "image_descriptor[{n}] binding={} element={} view={:?} sampler={:?}",
                bound.binding,
                bound.element,
                bound.view,
                bound.sampler
            );
            if let Some(view) = bound.view {
                self.log_draw_view(&mut out, id, "descriptor", view);
            }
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
