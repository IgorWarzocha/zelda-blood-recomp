use super::{Error, Executor, Runtime, vertex::Vertices};
use crate::record::{CounterCompare, DrawMesh, DrawMeshIndirect};
use vk::graphics::{self as g, api as v};

impl Executor {
    pub(super) fn graphics_mesh_condition(
        &mut self,
        runtime: &Runtime,
        state: &super::state::Snapshot,
    ) -> Result<bool, Error> {
        if let Some(condition) = state.condition {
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
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn graphics_mesh(
        &mut self,
        runtime: &Runtime,
        draw: &DrawMesh,
    ) -> Result<(), Error> {
        self.graphics.mesh_first = draw.first;
        if draw.is_3d {
            self.graphics.mesh_dim = draw.count;
        }
        let state = self.graphics.snapshot.clone();
        if (draw.is_3d && draw.count.contains(&0))
            || (!draw.is_3d && draw.count[0] == 0)
            || !state.render
        {
            return Ok(());
        }
        if !self.graphics_mesh_condition(runtime, &state)? {
            return Ok(());
        }
        if self.graphics_has_native(runtime, &state)? {
            return self.graphics_draw_native(
                runtime,
                &state,
                &super::draw::Draw {
                    primitive: 4,
                    count: 1,
                    instances: 1,
                    first: 0,
                    base_vertex: 0,
                    first_instance: self.graphics.base_instance,
                    index: None,
                },
                None,
                Some(super::native::MeshLaunch {
                    dispatch: g::MeshDispatch::Direct(if draw.is_3d {
                        draw.count
                    } else {
                        [draw.count[0], 1, 1]
                    }),
                    parameters: None,
                }),
            );
        }
        let groups = if draw.is_3d && draw.count.contains(&0) {
            0
        } else if draw.is_3d {
            draw.count
                .into_iter()
                .try_fold(1u32, |p, n| p.checked_mul(n))
                .ok_or_else(|| Error::Unsupported("NVN mesh 3D workgroup count overflow".into()))?
        } else {
            draw.count[0]
        };
        let mut transients = Vec::new();
        let result = (|| {
            let targets = self.graphics_targets(runtime, &state)?;
            let audit_depth_view = targets.depth.as_ref().map(|d| d.view);
            let viewport = state.viewport.unwrap_or(crate::record::Viewport {
                x: 0.,
                y: 0.,
                width: targets.area.extent.width as f32,
                height: targets.area.extent.height as f32,
                near: state.depth_range[0],
                far: state.depth_range[1],
            });
            self.viewport_size = [viewport.width, viewport.height];
            self.point_size = state.point_size;
            let shaders = self.graphics_mesh_shaders(runtime, &state, &targets.color_formats)?;
            let mesh = shaders
                .stages
                .iter()
                .find(|s| s.shader.stage == shader::Stage::Mesh)
                .ok_or(Error::Argument)?;
            let primitive = mesh.shader.mesh.ok_or(Error::Argument)?.topology as i32;
            let vertices = Vertices {
                bindings: Vec::new(),
                attributes: Vec::new(),
                buffers: Vec::new(),
            };
            let pipeline =
                self.graphics_pipeline(&state, primitive, &shaders, &targets, &vertices)?;
            let mut buffers = Vec::new();
            let mut images = Vec::new();
            let mut written = Vec::new();
            let mut storage_faults = Vec::new();
            let mut support = None;
            for stage in &shaders.stages {
                let (stage_buffers, stage_written, stage_fault) = self.descriptors(
                    runtime,
                    &stage.shader,
                    &stage.control,
                    &stage.code,
                    &mut transients,
                )?;
                for mut binding in stage_buffers {
                    if binding.binding == 0 {
                        support = Some(binding);
                    } else {
                        binding.binding += stage.binding_offset;
                        buffers.push(binding);
                    }
                }
                let mut stage_images = self.image_bindings(runtime, &stage.shader)?;
                for binding in &mut stage_images {
                    binding.binding += stage.binding_offset;
                }
                images.extend(stage_images);
                written.extend(stage_written);
                storage_faults.extend(stage_fault);
            }
            buffers.push(support.ok_or(Error::Argument)?);
            self.buffer_operation_aliases(
                buffers.iter().map(|b| (b.buffer, b.offset, b.size)),
                &written,
            )?;
            let scissor = self.device_scissor(&state, targets.area)?;
            for stage in &shaders.stages {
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
                        "mesh pipeline={pipeline} shaders={:?}",
                        shaders
                            .stages
                            .iter()
                            .map(|s| s.shader.cache_key)
                            .collect::<Vec<_>>()
                    )
                },
            )?;
            if !self.reported_draw {
                eprintln!("nvn: first mesh draw submit pipeline={pipeline}, groups={groups}");
            }
            let shading_rate = self.graphics_shading_rate(runtime, &state, &shaders)?;
            for &attached in &targets.written {
                self.bindless_image_write(runtime, attached)?;
            }
            self.validate_bindless_writes(&written)?;
            self.gpu
                .draw_mesh(&g::MeshPacket {
                    graphics: g::DrawPacket {
                        shading_rate,
                        indirect: None,
                        pipeline,
                        buffers: &buffers,
                        images: &images,
                        vertices: &[],
                        index: None,
                        colors: &targets.colors,
                        depth: targets.depth,
                        area: targets.area,
                        viewport: self.device_viewport(viewport, targets.area),
                        scissor,
                        count: 0,
                        instances: 0,
                        first: 0,
                        vertex_offset: 0,
                        first_instance: 0,
                    },
                    dispatch: g::MeshDispatch::Direct([groups, 1, 1]),
                })
                .map_err(Error::Renderer)?;
            self.audit_world_drawn(
                pipeline,
                targets.colors.first().and_then(|c| c.view),
                audit_depth_view,
            );
            self.retain_bindless();
            self.record_buffer_writes(runtime, &written)?;
            self.record_storage_fault_checks(runtime, &storage_faults)?;
            for stage in &shaders.stages {
                self.image_written(runtime, &stage.shader)?;
            }
            for target in targets.written {
                self.texture_written(runtime, target)?;
            }
            Ok(())
        })();
        if !result
            .as_ref()
            .is_err_and(|error: &Error| error.renderer_failure())
        {
            for id in transients {
                self.gpu.destroy_buffer(id).map_err(Error::Renderer)?;
            }
        }
        if result.is_ok() {
            self.note_draw_recorded(true);
        }
        result
    }

    pub(super) fn graphics_mesh_indirect(
        &mut self,
        runtime: &Runtime,
        draw: &DrawMeshIndirect,
    ) -> Result<(), Error> {
        if draw.max_draws <= 0 {
            return Ok(());
        }
        let state = self.graphics.snapshot.clone();
        if self.graphics_has_native(runtime, &state)? {
            return self.graphics_mesh_native_indirect(runtime, draw, &state);
        }
        let (first, count) = match self.graphics.mesh_indirect {
            Some((saved, first, count)) if saved == *draw => (first, count),
            Some(_) => return Err(Error::Argument),
            None => {
                let mut count = draw.max_draws as u32;
                if draw.has_count {
                    self.materialize_texture_address(runtime, draw.count_address.value(), 4)?;
                    let bytes = runtime.gpu_read(draw.count_address.value(), 4)?;
                    count = count.min(u32::from_le_bytes(bytes.try_into().unwrap()));
                }
                self.graphics.mesh_indirect = Some((*draw, 0, count));
                (0, count)
            }
        };
        // NVN task records are {count, 0, 0, first}; 3D records are {x,y,z}.
        // The task shader already adds the private C0+0x8f0 workgroup base.
        let words = if draw.is_3d { 3u64 } else { 4 };
        let stride = if draw.stride <= 0 {
            words * 4
        } else {
            draw.stride as u64
        };
        if stride < words * 4 || stride % 4 != 0 {
            return Err(Error::Unsupported("NVN mesh indirect stride".into()));
        }
        // Materialize each record separately: an earlier launch can write the
        // backing used by a later launch's indirect arguments.
        for index in first..count {
            let address = draw
                .address
                .value()
                .checked_add(u64::from(index) * stride)
                .ok_or(Error::Argument)?;
            self.materialize_texture_address(runtime, address, words * 4)?;
            let bytes = runtime.gpu_read(address, words as usize * 4)?;
            let word = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            if draw.multi {
                self.graphics.mesh_index = index;
            }
            let launch = if draw.is_3d {
                DrawMesh {
                    first: 0,
                    count: [word(0), word(4), word(8)],
                    is_3d: true,
                }
            } else {
                DrawMesh {
                    first: word(12),
                    count: [word(0), 1, 1],
                    is_3d: false,
                }
            };
            self.graphics_mesh(runtime, &launch)?;
            self.note_guest_launch();
            self.graphics.mesh_indirect = Some((*draw, index + 1, count));
            if self.recording_slice_reached((index - first + 1) as usize) {
                self.recording_budget_yield = true;
                return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
            }
        }
        if draw.multi && draw.is_3d {
            self.graphics.mesh_index = 0;
        }
        self.graphics.mesh_indirect = None;
        Ok(())
    }
}
