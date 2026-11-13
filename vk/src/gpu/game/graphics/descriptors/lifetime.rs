use super::*;

impl GameRenderer {
    /// Record a storage-image producer after recording its draw or dispatch.
    /// Later GPU consumers use queue dependencies, not a CPU-completion claim.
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
        // Descriptor validation already established cardinality, kinds and
        // unique elements. Walk bindings once instead of searching the entire
        // supplied image directory for every storage-array element.
        let storage: std::collections::HashSet<_> = declared
            .iter()
            .filter(|b| b.kind == vk::DescriptorType::STORAGE_IMAGE)
            .map(|b| b.binding)
            .collect();
        let mut views = std::collections::HashSet::new();
        let mut readonly = 0;
        let mut writers = 0;
        for bound in images.iter().filter(|b| storage.contains(&b.binding)) {
            if !bound.writes_storage(vk::DescriptorType::STORAGE_IMAGE) {
                readonly += 1;
                continue;
            }
            writers += 1;
            let view = bound.view.ok_or(Error::Unsupported)?;
            if views.insert(view) {
                self.storage_image_written(view)?;
            }
        }
        record_accesses(readonly, writers, views.len() as u64);
        Ok(())
    }
}

fn record_accesses(readonly: u64, writers: u64, views: u64) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static READONLY: AtomicU64 = AtomicU64::new(0);
    static WRITERS: AtomicU64 = AtomicU64::new(0);
    static VIEWS: AtomicU64 = AtomicU64::new(0);
    if readonly == 0 && writers == 0 {
        return;
    }
    let readonly = READONLY.fetch_add(readonly, Ordering::Relaxed) + readonly;
    let writers = WRITERS.fetch_add(writers, Ordering::Relaxed) + writers;
    let views = VIEWS.fetch_add(views, Ordering::Relaxed) + views;
    let calls = CALLS.fetch_add(1, Ordering::Relaxed) + 1;
    if calls.is_power_of_two() {
        eprintln!(
            "vk.storage_image_access calls={calls} readonly_entries={readonly} writer_entries={writers} unique_writer_views={views}; source-declared candidates, not executed stores or completion"
        );
    }
}
