//! Reconstruct after the original in-place HDR effects, before tone/composite.
use super::cone::Cone;
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::{
    graphics::Snapshot,
    native_shader::{Prepared, fork::Fork},
};
use shader::native::{self as n, ScenePostprocessStage as Stage};
use std::collections::HashMap;
use vk::graphics as g;

pub(in crate::native::replay) struct Composite {
    stages: Vec<Prepared>,
    images: Vec<g::ImageBinding>,
    color: g::ColorTarget,
    depth: Option<g::DepthTarget>,
    output: [u32; 2],
}

impl Executor {
    pub(in crate::native::replay) fn prepare_scene_composite(
        &mut self,
        runtime: &DeviceSession,
        state: &Snapshot,
        fragment: Option<&n::Source>,
        stages: &[Prepared],
        packet: &g::DrawPacket<'_>,
        depth_state: &g::DepthState,
        transients: &mut Vec<u64>,
    ) -> Result<Option<Composite>, Error> {
        let Some(fragment) = fragment else {
            return Ok(None);
        };
        if self.scene_stage(fragment)? != Some(Stage::Composite) {
            return Ok(None);
        }
        let captured = self.scene.captured.as_ref().ok_or(Error::Argument)?;
        let (image, input) = (captured.image, captured.extent);
        if !packet
            .images
            .iter()
            .filter_map(|binding| binding.view)
            .any(|view| self.scene_view_image(view).ok() == Some(image))
        {
            return Ok(None);
        }
        let output = self.scene.output.ok_or(Error::Argument)?;
        if packet.depth.is_some() && (depth_state.test || depth_state.write || depth_state.stencil)
        {
            return Err(Error::Unsupported(
                "scene composite has enabled depth/stencil effects; its depth domain cannot be replaced by an unobserved private attachment".into(),
            ));
        }
        if stages.iter().any(|stage| {
            stage.artifact.interface.global_access & n::ACCESS_WRITE != 0
                || !stage.image_writes.is_empty()
        }) {
            return Err(Error::Unsupported(
                "scene composite has shader global/image writes".into(),
            ));
        }
        if packet.colors.len() != 1
            || packet.area.offset != v::Offset2D::default()
            || [packet.area.extent.width, packet.area.extent.height] != input
            || packet.viewport.x != 0.0
            || packet.viewport.width != input[0] as f32
            || !((packet.viewport.y == 0.0 && packet.viewport.height == input[1] as f32)
                || (packet.viewport.y == input[1] as f32
                    && packet.viewport.height == -(input[1] as f32)))
            || packet.scissor.offset != v::Offset2D::default()
            || [packet.scissor.extent.width, packet.scissor.extent.height] != input
        {
            return Err(Error::Unsupported(
                "scene composite target, viewport or scissor is not the complete HDR domain".into(),
            ));
        }
        self.scene_known_bindings(runtime, fragment)?;
        let mut cone = self.scene.cone.take().unwrap_or_default();
        let result = self.scene_composite_resources(
            runtime, state, stages, packet, input, output, image, &mut cone, transients,
        );
        self.scene.cone = Some(cone);
        result.map(Some)
    }

    fn scene_composite_resources(
        &mut self,
        runtime: &DeviceSession,
        state: &Snapshot,
        stages: &[Prepared],
        packet: &g::DrawPacket<'_>,
        input: [u32; 2],
        output: [u32; 2],
        image: u64,
        cone: &mut Cone,
        transients: &mut Vec<u64>,
    ) -> Result<Composite, Error> {
        if cone.next != Stage::Composite {
            return Err(Error::Unsupported(
                "scene composite repeated after its private lineage advanced".into(),
            ));
        }
        if self.scene.resolved.is_none() {
            // All earlier guest in-place HDR effects have now recorded. Freeze
            // these texels before their B10 storage becomes the RGB9E5 alias.
            let color_cut = self.snapshot_scene_color(image, input)?;
            self.scene
                .captured
                .as_mut()
                .ok_or(Error::Argument)?
                .color_cut = Some(color_cut);
            let output_ids = vk::SceneOutput {
                image: self.id()?,
                view: self.id()?,
            };
            let generation = self
                .gpu
                .texture_write_generation(color_cut)
                .map_err(Error::Renderer)?;
            let scene = self
                .gpu
                .resolve_scene(color_cut, self.scene.frame, output_ids)
                .map_err(Error::Renderer)?;
            self.record_scene_status(runtime, scene.status, scene.sealed)?;
            self.scene.resolved = Some(Resolved {
                output: output_ids,
                source_generation: generation,
                consumed: false,
            });
            cone.resources.map_external(
                image,
                output_ids.image,
                v::Format::R16G16B16A16_SFLOAT,
                output,
                true,
            );
        }
        let captured = self.scene.captured.as_ref().ok_or(Error::Argument)?;
        let generation = self
            .gpu
            .texture_write_generation(captured.color_cut.ok_or(Error::Argument)?)
            .map_err(Error::Renderer)?;
        if generation
            != self
                .scene
                .resolved
                .as_ref()
                .ok_or(Error::Argument)?
                .source_generation
        {
            return Err(Error::Unsupported(
                "immutable pre-tone HDR cut changed during suspension".into(),
            ));
        }
        let original = packet.colors[0].view.ok_or(Error::Argument)?;
        let target = self.scene_view_image(original)?;
        if target == image {
            return Err(Error::Unsupported(
                "scene tone/composite unexpectedly aliases its HDR input".into(),
            ));
        }
        self.scene_private_image(
            &mut cone.resources,
            target,
            v::Format::B10G11R11_UFLOAT_PACK32,
            output,
            &[],
        )?;
        let color = g::ColorTarget {
            view: Some(
                self.scene_private_view(&mut cone.resources, original)?
                    .ok_or(Error::Argument)?,
            ),
            clear: packet.colors[0].clear,
        };
        // Disabled tests do not make the attachment absent from the original
        // pipeline's rendering contract. Keep its format and full-canvas size,
        // without attaching or modifying the guest's lower-resolution depth.
        let depth = if let Some(original) = packet.depth.as_ref() {
            let mut private =
                self.scene_private_depth(&mut cone.resources, original.view, output)?;
            private.clear = original.clear;
            Some(private)
        } else {
            None
        };
        let mut replacements = HashMap::new();
        for binding in packet.images {
            if let Some(view) = binding.view
                && let Some(private) = self.scene_private_view(&mut cone.resources, view)?
            {
                replacements.insert(view, private);
            }
        }
        if replacements.is_empty() {
            return Err(Error::Argument);
        }
        let mut private_stages = Vec::new();
        for stage in stages {
            let source = self.native_scene_stage_source(runtime, state, stage.artifact.stage)?;
            let stage_images: HashMap<_, _> = replacements
                .iter()
                .filter(|(view, _)| {
                    stage
                        .images
                        .iter()
                        .any(|binding| binding.view == Some(**view))
                })
                .map(|(view, private)| (*view, *private))
                .collect();
            private_stages.push(self.fork_native_shader(
                runtime,
                &source,
                stage,
                Fork {
                    words: &[],
                    spans: &[],
                    images: &stage_images,
                    private_writes: Some(Stage::Composite),
                    canonical_output: false,
                    dispatch_groups: None,
                },
                transients,
            )?);
        }
        let images = private_stages
            .iter()
            .flat_map(|stage| &stage.images)
            .map(|image| g::ImageBinding {
                binding: image.binding,
                element: image.element,
                view: image.view,
                sampler: image.sampler,
                storage_write: image.storage_write,
            })
            .collect();
        Ok(Composite {
            stages: private_stages,
            images,
            color,
            depth,
            output,
        })
    }

    fn native_scene_stage_source(
        &self,
        runtime: &DeviceSession,
        state: &Snapshot,
        stage: n::Stage,
    ) -> Result<std::sync::Arc<n::Source>, Error> {
        state
            .programs
            .iter()
            .flatten()
            .filter_map(|serial| runtime.shared.programs.get(serial))
            .find_map(|program| {
                program
                    .stages
                    .iter()
                    .filter_map(|entry| entry.native.as_ref())
                    .find(|source| source.info().is_ok_and(|info| info.stage == stage))
                    .cloned()
            })
            .ok_or(Error::Argument)
    }

    pub(in crate::native::replay) fn record_scene_composite(
        &mut self,
        runtime: &DeviceSession,
        composite: Composite,
        packet: &g::DrawPacket<'_>,
        fixed: Option<&g::NativeGraphicsState>,
        primitive: i32,
    ) -> Result<(), Error> {
        let output = v::Extent2D {
            width: composite.output[0],
            height: composite.output[1],
        };
        let area = v::Rect2D {
            offset: v::Offset2D::default(),
            extent: output,
        };
        let packet = g::DrawPacket {
            shading_rate: packet.shading_rate,
            pipeline: packet.pipeline,
            buffers: packet.buffers,
            images: &composite.images,
            vertices: packet.vertices,
            index: packet.index.as_ref().map(|index| g::IndexBuffer {
                buffer: index.buffer,
                offset: index.offset,
                size: index.size,
                kind: index.kind,
            }),
            colors: std::slice::from_ref(&composite.color),
            depth: composite.depth,
            area,
            viewport: v::Viewport {
                y: if packet.viewport.height < 0.0 {
                    output.height as f32
                } else {
                    0.0
                },
                width: output.width as f32,
                height: (output.height as f32).copysign(packet.viewport.height),
                ..packet.viewport
            },
            scissor: area,
            count: packet.count,
            instances: packet.instances,
            first: packet.first,
            vertex_offset: packet.vertex_offset,
            first_instance: packet.first_instance,
            indirect: packet.indirect,
        };
        let mut roots = [0; n::STAGE_COUNT];
        let mut uses = Vec::new();
        for stage in &composite.stages {
            roots[stage.artifact.stage.native_index()] = stage.root;
            uses.extend_from_slice(&stage.uses);
        }
        self.gpu
            .draw_native(&packet, &roots, &uses, fixed, None)
            .map_err(Error::Renderer)?;
        let facts = std::sync::Arc::new(super::super::storage_fault::GraphicsLaunch::new(
            &packet, primitive, None,
        ));
        let faults: Vec<_> = composite
            .stages
            .iter()
            .map(|stage| {
                let mut fault = stage.fault.clone();
                fault.graphics_launch(facts.clone());
                fault
            })
            .collect();
        self.record_storage_fault_checks(runtime, &faults)?;
        self.scene.cone.as_mut().ok_or(Error::Argument)?.next = Stage::TileClassify;
        Ok(())
    }
}
