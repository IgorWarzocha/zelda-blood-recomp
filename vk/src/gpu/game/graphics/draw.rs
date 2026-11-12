mod feedback;
pub(super) mod preflight;
mod record;
mod target;
use super::{super::GameRenderer, DrawPacket, MeshDispatch, MeshPacket, texture::View};
use crate::Error;
use ash::vk;

impl GameRenderer {
    pub fn supports_uint8_indices(&self) -> bool {
        self.logical.index_type_uint8
    }

    pub fn supports_indirect_first_instance(&self) -> bool {
        self.logical.draw_indirect_first_instance
    }

    pub fn draw(&mut self, packet: &DrawPacket<'_>) -> Result<(), Error> {
        self.draw_packet(packet, None, None)
    }

    pub fn draw_mesh(&mut self, packet: &MeshPacket<'_>) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let dispatch = self
            .validate_mesh(packet.graphics.pipeline, packet.dispatch)
            .map_err(|error| {
                self.report_draw_failure(
                    &packet.graphics,
                    Some(packet.dispatch),
                    "mesh_validation",
                    error,
                );
                error
            })?;
        if matches!(dispatch, MeshDispatch::Direct(groups) if groups.contains(&0))
            || matches!(dispatch, MeshDispatch::Indirect { count: 0, .. })
        {
            return Ok(());
        }
        self.draw_packet(&packet.graphics, Some(dispatch), None)
    }

    pub(in crate::gpu::game) fn draw_packet(
        &mut self,
        packet: &DrawPacket<'_>,
        mesh: Option<MeshDispatch>,
        native: Option<super::super::native::Invocation<'_>>,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self
            .graphics
            .pipelines
            .get(&packet.pipeline)
            .is_some_and(|p| p.native.is_some() != native.is_some())
        {
            return Err(Error::Phase);
        }
        if mesh.is_none()
            && packet.indirect.is_none()
            && (packet.count == 0 || packet.instances == 0)
        {
            return Ok(());
        }
        if let Some(args) = packet.indirect {
            if mesh.is_some()
                || packet.index.is_none()
                || !self.logical.draw_indirect_first_instance
            {
                return Err(Error::Unsupported);
            }
            self.validate_indirect_buffer(args, 20)?;
        }
        self.validate_native_dynamic_state(packet.pipeline, native.as_ref())?;
        let preflight::ResolvedDraw {
            mut colors,
            mut depth,
            mut stencil,
            written,
            mut descriptors,
            set_layout,
            mut validation,
        } = self.preflight_draw(packet, mesh)?;
        let feedback = self.feedback_images(packet);
        let feedback_views: Vec<_> = if feedback.is_empty() {
            Vec::new()
        } else {
            packet
                .images
                .iter()
                .filter_map(|b| b.view)
                .chain(packet.colors.iter().filter_map(|c| c.view))
                .chain(packet.depth.iter().map(|d| d.view))
                .filter_map(|id| self.graphics.views.get(&id))
                .filter(|v| feedback.contains(&v.image))
                .map(|v| v.handle)
                .collect()
        };
        descriptors.feedback_layout(&feedback_views);
        for target in colors
            .iter_mut()
            .chain(depth.iter_mut())
            .chain(stencil.iter_mut())
        {
            if feedback_views.contains(&target.image_view) {
                target.image_layout = vk::ImageLayout::ATTACHMENT_FEEDBACK_LOOP_OPTIMAL_EXT;
            }
        }
        let heap_plan = self.graphics.pipelines[&packet.pipeline].heap.clone();
        let descriptor_result = if let Some(plan) = heap_plan {
            self.heap_descriptors(packet.pipeline, &plan, descriptors)
                .map(|heap| {
                    (
                        vk::DescriptorPool::null(),
                        vk::DescriptorSet::null(),
                        Some(heap),
                    )
                })
        } else if native.is_some()
            && self.graphics.pipelines[&packet.pipeline]
                .bindings
                .is_empty()
        {
            Ok((vk::DescriptorPool::null(), vk::DescriptorSet::null(), None))
        } else {
            self.allocate_descriptors(set_layout, descriptors)
                .map(|(pool, set)| (pool, set, None))
        };
        let (pool, set, heap) = descriptor_result.map_err(|error| {
            self.report_validated_draw_failure(
                packet,
                mesh,
                "descriptor_allocation",
                error,
                &mut validation,
            );
            error
        })?;
        if pool != vk::DescriptorPool::null() {
            validation.descriptor_allocation = Some((pool, set));
        }
        let shading_rate = match self.prepare_shading_rate(packet) {
            Ok(rate) => rate,
            Err(error) => {
                if let Some(heap) = heap {
                    self.defer_buffer_recycle(
                        super::super::buffer_pool::Kind::DescriptorHeap,
                        heap.buffer,
                    );
                }
                if pool != vk::DescriptorPool::null() {
                    self.defer_release(move |device| unsafe {
                        device.destroy_descriptor_pool(pool, None)
                    });
                }
                return Err(error);
            }
        };
        let result = self.record_draw(
            packet,
            &colors,
            depth.as_ref(),
            stencil.as_ref(),
            set,
            heap.as_ref(),
            mesh,
            shading_rate.as_ref(),
            &feedback,
            native.as_ref(),
        );
        if let Some(heap) = heap {
            self.defer_buffer_recycle(super::super::buffer_pool::Kind::DescriptorHeap, heap.buffer);
        }
        if pool != vk::DescriptorPool::null() {
            self.defer_release(move |device| unsafe { device.destroy_descriptor_pool(pool, None) });
        }
        result.map_err(|error| {
            self.report_validated_draw_failure(
                packet,
                mesh,
                "record_or_submit",
                error,
                &mut validation,
            );
            error
        })?;
        if let Some(native) = native {
            self.note_buffer_ranges(native.buffers.iter().map(|u| (u.buffer, u.offset, u.size)))?;
        }
        self.note_buffer_ranges(
            packet
                .buffers
                .iter()
                .map(|b| (b.buffer, b.offset, b.size))
                .chain(packet.vertices.iter().map(|b| (b.buffer, b.offset, b.size)))
                .chain(packet.index.iter().map(|b| (b.buffer, b.offset, b.size))),
        )?;
        if let Some(args) = packet.indirect {
            self.note_buffer_ranges([(args.buffer, args.offset, 20)])?;
        }
        match mesh {
            Some(MeshDispatch::Indirect {
                buffer,
                offset,
                count,
                stride,
            }) => {
                let size = u64::from(count.saturating_sub(1))
                    .checked_mul(u64::from(stride))
                    .and_then(|n| n.checked_add(12))
                    .ok_or(Error::Memory)?;
                self.note_buffer_ranges([(buffer, offset, size)])?;
            }
            Some(MeshDispatch::IndirectCount {
                buffer,
                offset,
                count_buffer,
                count_offset,
                max_count,
                stride,
            }) => {
                let size = u64::from(max_count.saturating_sub(1))
                    .checked_mul(u64::from(stride))
                    .and_then(|n| n.checked_add(12))
                    .ok_or(Error::Memory)?;
                self.note_buffer_ranges([(buffer, offset, size), (count_buffer, count_offset, 4)])?;
            }
            _ => {}
        }
        let declared = self.graphics.pipelines[&packet.pipeline].bindings.clone();
        self.note_texel_bindings(packet.images, &declared)?;
        self.compute_written_images(packet.images, &declared)
            .map_err(|error| {
                self.report_validated_draw_failure(
                    packet,
                    mesh,
                    "storage_write_tracking",
                    error,
                    &mut validation,
                );
                error
            })?;
        for (id, level, layer, aspects) in written {
            self.note_texture_write(id)?;
            let image = self.graphics.images.get_mut(&id).ok_or(Error::Missing)?;
            // Only a full attachment render area establishes defined contents for a new image.
            if packet.area.offset == vk::Offset2D::default()
                // A 2D attachment is only one Z slice of a 3D mip. Preserve
                // an existing whole-volume proof, never invent one here.
                && image.kind != vk::ImageType::TYPE_3D
                && packet.area.extent.width == (image.extent.width >> level).max(1)
                && packet.area.extent.height == (image.extent.height >> level).max(1)
            {
                image.initialized[(layer * image.levels + level) as usize] |= aspects;
            }
        }
        Ok(())
    }
}
