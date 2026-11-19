//! Original compute kernels run on private images and private compacted lists.
use super::cone::{Cone, PrivateBuffer};
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::native_shader::{Prepared, fork::Fork};
use shader::native::{self as n, ScenePostprocessStage as Stage};
use std::collections::HashMap;
use vk::graphics as g;

pub(in crate::native::replay) struct Compute {
    shader: Prepared,
    groups: [u32; 3],
    indirect: Option<g::IndirectBuffer>,
    stage: Stage,
}

impl Executor {
    pub(in crate::native::replay) fn scene_compute_stage(
        &self,
        source: &n::Source,
    ) -> Result<Option<Stage>, Error> {
        let stage = self.scene_stage(source)?;
        Ok(stage.filter(|_| self.scene.cone.is_some()))
    }

    pub(in crate::native::replay) fn prepare_scene_compute(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        original: &Prepared,
        groups: [u32; 3],
        indirect: Option<g::IndirectBuffer>,
        transients: &mut Vec<u64>,
    ) -> Result<Option<Compute>, Error> {
        let Some(stage) = self.scene_compute_stage(source)? else {
            return Ok(None);
        };
        let mut cone = self.scene.cone.take().ok_or(Error::Argument)?;
        let result = self.scene_compute_resources(
            runtime, source, original, groups, indirect, stage, &mut cone, transients,
        );
        self.scene.cone = Some(cone);
        result.map(Some)
    }

    fn scene_compute_resources(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        original: &Prepared,
        groups: [u32; 3],
        indirect: Option<g::IndirectBuffer>,
        stage: Stage,
        cone: &mut Cone,
        transients: &mut Vec<u64>,
    ) -> Result<Compute, Error> {
        if cone.next != stage || stage == Stage::Composite {
            return Err(Error::Unsupported(format!(
                "scene postprocess order expected {:?}, received {stage:?}",
                cone.next
            )));
        }
        if indirect.is_some() != (stage == Stage::TileResolve) {
            return Err(Error::Unsupported(
                "scene compute dispatch kind changed".into(),
            ));
        }
        self.scene_known_bindings(runtime, source)?;
        let input = self.scene.captured.as_ref().ok_or(Error::Argument)?.extent;
        let output = self.scene.output.ok_or(Error::Argument)?;
        let mut parameters = parameters::parameters(
            stage,
            original.driver_bytes()?,
            input,
            output,
            output,
            groups,
        )
        .map_err(|reason| Error::Unsupported(format!("scene postprocess {stage:?}: {reason}")))?;
        if let Some(expected) = match stage {
            Stage::TileClassify => Some([input[0].div_ceil(32), input[1].div_ceil(24), 1]),
            Stage::Pack => Some([input[0].div_ceil(16), input[1].div_ceil(16), 1]),
            _ => None,
        } {
            if groups != expected {
                return Err(Error::Unsupported(
                    "scene original compute domain does not match its shader tile".into(),
                ));
            }
        }
        let groups = parameters.groups.unwrap_or(groups);
        let mut spans = Vec::new();
        if stage == Stage::TileClassify {
            self.scene_compaction_buffers(cone, groups)?;
        }
        if matches!(stage, Stage::TileClassify | Stage::TileResolve) {
            let list = cone.list.as_ref().ok_or(Error::Argument)?;
            let counter = cone.counter.as_ref().ok_or(Error::Argument)?;
            let write = stage == Stage::TileClassify;
            for (buffer, at, access) in [
                (
                    list,
                    if write { 0x110 } else { 0x1c0 },
                    if write {
                        n::ACCESS_WRITE
                    } else {
                        n::ACCESS_READ
                    },
                ),
                (
                    counter,
                    if write { 0x120 } else { 0x130 },
                    if write {
                        n::ACCESS_READ | n::ACCESS_WRITE
                    } else {
                        n::ACCESS_READ
                    },
                ),
            ] {
                parameters.words.extend([
                    (at, buffer.token as u32),
                    (at + 4, (buffer.token >> 32) as u32),
                ]);
                spans.push(self.scene_private_span(buffer, access)?);
            }
            if write {
                parameters.words.push((0x78, cone.capacity));
            }
        }
        let indirect = if let Some(original_args) = indirect {
            let id = if let Some(id) = cone.indirect {
                id
            } else {
                let id = self.id()?;
                self.gpu.create_buffer(id, 12).map_err(Error::Renderer)?;
                cone.indirect = Some(id);
                id
            };
            // Y/Z are original ordered GPU parameters, not assumed ones. Only
            // the new classifier owns X, through its atomicMax counter word.
            self.gpu
                .copy_buffer(original_args.buffer, original_args.offset, id, 0, 12)
                .map_err(Error::Renderer)?;
            self.gpu
                .copy_buffer(
                    cone.counter.as_ref().ok_or(Error::Argument)?.id,
                    4,
                    id,
                    0,
                    4,
                )
                .map_err(Error::Renderer)?;
            Some(g::IndirectBuffer {
                buffer: id,
                offset: 0,
            })
        } else {
            None
        };
        let mut images = HashMap::new();
        let writers: Vec<_> = original
            .images
            .iter()
            .filter(|image| image.storage_write == Some(true))
            .filter_map(|image| image.view)
            .collect();
        if writers.len() != 1 || original.image_writes.len() != 1 {
            return Err(Error::Unsupported(
                "scene compute requires its exact single original image writer".into(),
            ));
        }
        let original_target = self.scene_view_image(writers[0])?;
        let attached = original.image_writes[0];
        let desc = runtime
            .shared
            .textures
            .get(&attached.serial.value())
            .ok_or(Error::Object(attached.serial.value()))?
            .desc;
        let target_view = self.texture_view_specification(attached, writers[0])?;
        let target_format = target_view.format;
        let whole = desc.target == 1
            && desc.depth.max(1) == 1
            && desc.levels.max(1) == 1
            && desc.samples.max(1) == 1
            && target_view.kind == v::ImageViewType::TYPE_2D
            && target_view.aspect == v::ImageAspectFlags::COLOR
            && target_view.base_level == 0
            && target_view.levels == 1
            && target_view.base_layer == 0
            && target_view.layers == 1;
        let (format, size, aliases) = match stage {
            Stage::TileClassify => (
                v::Format::R16G16_UINT,
                [output[0].div_ceil(4), output[1].div_ceil(4)],
                &[][..],
            ),
            Stage::TileResolve => (
                v::Format::R32_UINT,
                output,
                &[v::Format::R8G8B8A8_UNORM][..],
            ),
            Stage::Pack => (
                v::Format::R32_UINT,
                output,
                &[v::Format::E5B9G9R9_UFLOAT_PACK32][..],
            ),
            Stage::Neural => (v::Format::B10G11R11_UFLOAT_PACK32, output, &[][..]),
            Stage::Composite => return Err(Error::Argument),
        };
        let expected_size = match stage {
            Stage::TileClassify => [input[0].div_ceil(4), input[1].div_ceil(4)],
            Stage::Neural => output,
            _ => input,
        };
        if target_format != format
            || [desc.width, desc.height] != expected_size
            || !whole
            || self.scene_image(attached)?.1 != original_target
        {
            return Err(Error::Unsupported(
                "scene compute original target format or extent changed".into(),
            ));
        }
        // Check inputs before replacing the HDR's native identity with its
        // later packed alias. The pack's writes must not read their own target.
        let mut sampled = 0;
        for binding in &original.images {
            if binding.storage_write == Some(false)
                && let Some(view) = binding.view
                && let Some(private) = self.scene_private_view(&mut cone.resources, view)?
            {
                images.insert(view, private);
                sampled += 1;
            }
        }
        let expected_sampled = if stage == Stage::Pack { 2 } else { 1 };
        if sampled != expected_sampled {
            return Err(Error::Unsupported(
                "scene compute lost its exact preceding private image lineage".into(),
            ));
        }
        if stage != Stage::Neural {
            self.scene_private_image(&mut cone.resources, original_target, format, size, aliases)?;
            images.insert(
                writers[0],
                self.scene_private_view(&mut cone.resources, writers[0])?
                    .ok_or(Error::Argument)?,
            );
        }
        let mut shader = self.fork_native_shader(
            runtime,
            source,
            original,
            Fork {
                words: &parameters.words,
                spans: &spans,
                images: &images,
                private_writes: Some(stage),
                canonical_output: stage == Stage::Neural,
                dispatch_groups: indirect.is_none().then_some(groups),
            },
            transients,
        )?;
        if let (Some(args), Some((buffer, offset, _))) = (indirect, shader.driver) {
            self.gpu
                .copy_buffer(args.buffer, args.offset, buffer, offset + 4, 12)
                .map_err(Error::Renderer)?;
        }
        shader
            .fault
            .native_launch(self, runtime, groups, indirect, None)?;
        Ok(Compute {
            shader,
            groups,
            indirect,
            stage,
        })
    }

    fn scene_compaction_buffers(&mut self, cone: &mut Cone, groups: [u32; 3]) -> Result<(), Error> {
        let capacity = groups[0]
            .checked_mul(groups[1])
            .and_then(|n| n.checked_mul(768))
            .ok_or(Error::Argument)?;
        let limit = self.gpu.native_compute_group_limits();
        if capacity.checked_add(95).is_none()
            || capacity.div_ceil(96) > limit[0]
            || groups[0] > limit[0]
            || groups[1] > limit[1]
        {
            return Err(Error::Unsupported(
                "scene private compaction exceeds actual compute dispatch limits".into(),
            ));
        }
        if cone.list.is_none() {
            cone.list = Some(self.scene_private_buffer(u64::from(capacity) * 4)?);
            cone.counter = Some(self.scene_private_buffer(8)?);
            cone.capacity = capacity;
        }
        if cone.capacity != capacity {
            return Err(Error::Argument);
        }
        // A resumed preparation has not recorded the classifier. Clear only
        // its private producer words; no accepted guest counter is touched.
        self.gpu
            .fill_buffer(cone.counter.as_ref().ok_or(Error::Argument)?.id, 0, 8, 0)
            .map_err(Error::Renderer)
    }

    fn scene_private_span(
        &self,
        buffer: &PrivateBuffer,
        access: u32,
    ) -> Result<(n::MemorySpan, vk::NativeBufferUse), Error> {
        let physical = self
            .gpu
            .buffer_device_address(buffer.id, 0, buffer.bytes)
            .map_err(Error::Renderer)?;
        Ok((
            n::MemorySpan {
                guest: buffer.token,
                physical,
                bytes: buffer.bytes,
                access,
            },
            vk::NativeBufferUse {
                buffer: buffer.id,
                offset: 0,
                size: buffer.bytes,
                write: access & n::ACCESS_WRITE != 0,
                stages: v::ShaderStageFlags::COMPUTE,
            },
        ))
    }

    pub(in crate::native::replay) fn record_scene_compute(
        &mut self,
        runtime: &DeviceSession,
        compute: Compute,
        pipeline: u64,
    ) -> Result<(), Error> {
        let mut roots = [0; n::STAGE_COUNT];
        roots[n::Stage::Compute.native_index()] = compute.shader.root;
        self.gpu
            .dispatch_native_resources(
                pipeline,
                compute.groups,
                compute.indirect,
                &roots,
                &compute.shader.uses,
                &[],
                &compute.shader.images,
            )
            .map_err(Error::Renderer)?;
        self.record_storage_fault_checks(runtime, &[compute.shader.fault])?;
        // The enclosing original dispatch publishes its image ownership after
        // both recordings. In the neural stage this is the same canvas, whose
        // final pixels and both fault verdicts belong to that one guest command.
        let next = match compute.stage {
            Stage::TileClassify => Stage::TileResolve,
            Stage::TileResolve => Stage::Pack,
            Stage::Pack => Stage::Neural,
            Stage::Neural => {
                self.scene
                    .resolved
                    .as_mut()
                    .ok_or(Error::Argument)?
                    .consumed = true;
                Stage::Neural
            }
            Stage::Composite => return Err(Error::Argument),
        };
        self.scene.cone.as_mut().ok_or(Error::Argument)?.next = next;
        Ok(())
    }
}
