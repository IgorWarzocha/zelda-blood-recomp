use super::super::GameRenderer;
use crate::Error;
use ash::vk;

impl GameRenderer {
    pub fn clear_color_uint(&mut self, view_id: u64, rgba: [u32; 4]) -> Result<(), Error> {
        self.validate_clear_kind(view_id, true, rgba.iter().all(|&v| v == 0))?;
        self.clear_texture(
            view_id,
            vk::ImageAspectFlags::COLOR,
            vk::ClearColorValue { uint32: rgba },
            vk::ClearDepthStencilValue::default(),
        )
    }
    pub fn clear_color(&mut self, view_id: u64, rgba: [f32; 4]) -> Result<(), Error> {
        self.validate_clear_kind(view_id, false, rgba.iter().all(|&v| v.to_bits() == 0))?;
        self.clear_texture(
            view_id,
            vk::ImageAspectFlags::COLOR,
            vk::ClearColorValue { float32: rgba },
            vk::ClearDepthStencilValue::default(),
        )
    }

    fn validate_clear_kind(&self, view_id: u64, integer: bool, zero: bool) -> Result<(), Error> {
        let view = self.graphics.views.get(&view_id).ok_or(Error::Missing)?;
        if !zero && (super::blit::integer_class(view.format) != 0) != integer {
            return Err(Error::Unsupported);
        }
        Ok(())
    }

    pub fn clear_depth_stencil(
        &mut self,
        view_id: u64,
        depth: Option<f32>,
        stencil: Option<u32>,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if depth.is_some_and(|v| !v.is_finite() || !(0.0..=1.0).contains(&v)) {
            return Err(Error::Unsupported);
        }
        let mut aspect = vk::ImageAspectFlags::empty();
        if depth.is_some() {
            aspect |= vk::ImageAspectFlags::DEPTH;
        }
        if stencil.is_some() {
            aspect |= vk::ImageAspectFlags::STENCIL;
        }
        if aspect.is_empty() {
            return Ok(());
        }
        self.clear_texture(
            view_id,
            aspect,
            vk::ClearColorValue::default(),
            vk::ClearDepthStencilValue {
                depth: depth.unwrap_or_default(),
                stencil: stencil.unwrap_or_default(),
            },
        )
    }

    fn clear_texture(
        &mut self,
        view_id: u64,
        aspect: vk::ImageAspectFlags,
        color: vk::ClearColorValue,
        depth: vk::ClearDepthStencilValue,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let view = self.graphics.views.get(&view_id).ok_or(Error::Missing)?;
        let image = self
            .graphics
            .images
            .get(&view.image)
            .ok_or(Error::Missing)?;
        // ClearColorImage addresses array layers, not attachment Z slices.
        if view.depth_slice {
            eprintln!(
                "vk.view_failure operation=clear-image depth_slice_view={view_id} image={} mip={} z={} requires-attachment-clear",
                view.image, view.base_level, view.base_layer
            );
            return Err(Error::Unsupported);
        }
        if !view.aspect.contains(aspect) {
            return Err(Error::Unsupported);
        }
        // ClearColorImage has no block-compressed or planar interpretation.
        if aspect == vk::ImageAspectFlags::COLOR && !(1..=123).contains(&image.format.as_raw()) {
            return Err(Error::Unsupported);
        }
        if view.format != image.format {
            return Err(Error::Unsupported);
        }
        let image_id = view.image;
        let handle = image.handle;
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(aspect)
            .base_mip_level(view.base_level)
            .level_count(view.levels)
            .base_array_layer(view.base_layer)
            .layer_count(view.layers);
        let command = self.begin_graphics()?;
        self.order_accesses(
            command,
            vec![self.texture_access(image_id, vk::PipelineStageFlags2::CLEAR, true)],
        );
        unsafe {
            if aspect == vk::ImageAspectFlags::COLOR {
                self.logical.device.cmd_clear_color_image(
                    command,
                    handle,
                    vk::ImageLayout::GENERAL,
                    &color,
                    &[range],
                );
            } else {
                self.logical.device.cmd_clear_depth_stencil_image(
                    command,
                    handle,
                    vk::ImageLayout::GENERAL,
                    &depth,
                    &[range],
                );
            }
        }
        self.finish_graphics()?;
        self.note_texture_write(image_id)?;
        let image = self
            .graphics
            .images
            .get_mut(&image_id)
            .ok_or(Error::Missing)?;
        for layer in range.base_array_layer..range.base_array_layer + range.layer_count {
            for level in range.base_mip_level..range.base_mip_level + range.level_count {
                image.initialized[(layer * image.levels + level) as usize] |= aspect;
            }
        }
        Ok(())
    }
}
