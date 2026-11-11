use super::*;

impl GameRenderer {
    /// Called only after the dispatch/draw fence succeeds, for actual storage
    /// image bindings. Contents are guest shader output, never a host fill.
    pub(in super::super::super) fn storage_image_written(
        &mut self,
        view_id: u64,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let image_id = self
            .graphics
            .views
            .get(&view_id)
            .ok_or(Error::Missing)?
            .image;
        self.note_texture_write(image_id)?;
        let view = self.graphics.views.get(&view_id).ok_or(Error::Missing)?;
        if !view.usage.contains(vk::ImageUsageFlags::STORAGE) {
            return Err(Error::Unsupported);
        }
        let image = self
            .graphics
            .images
            .get_mut(&view.image)
            .ok_or(Error::Missing)?;
        for layer in view.base_layer..view.base_layer + view.layers {
            for level in view.base_level..view.base_level + view.levels {
                image.initialized[(layer * image.levels + level) as usize] |= view.aspect;
            }
        }
        Ok(())
    }

    pub(in super::super::super) fn compute_written_images(
        &mut self,
        images: &[ImageBinding],
        declared: &[DescriptorBinding],
    ) -> Result<(), Error> {
        for binding in declared
            .iter()
            .filter(|b| b.kind == vk::DescriptorType::STORAGE_IMAGE)
        {
            for element in 0..binding.count {
                let bound = images
                    .iter()
                    .find(|b| b.binding == binding.binding && b.element == element)
                    .ok_or(Error::Missing)?;
                self.storage_image_written(bound.view.ok_or(Error::Unsupported)?)?;
            }
        }
        Ok(())
    }
}
