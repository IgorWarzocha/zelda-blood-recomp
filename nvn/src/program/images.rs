//! Reader visibility is a stage-specific proof. A transfer acquire does not
//! publish the same bytes to shader or attachment readers.
use crate::{execute::ImageUse, surface::Transfer};
use ash::vk;
use std::collections::HashMap;

#[derive(Clone, Copy)]
enum Visibility {
    AllReaders,
    CopyReaders,
    OtherReader,
    Written,
}

#[derive(Default)]
pub(super) struct Images(HashMap<vk::Image, Visibility>);

impl Images {
    pub(super) fn written(&self, image: vk::Image) -> bool {
        matches!(self.0.get(&image), Some(Visibility::Written))
    }

    pub(super) fn reader_ready(&self, use_: &ImageUse) -> bool {
        matches!(
            self.0.get(&use_.surface.0.handle),
            Some(Visibility::AllReaders)
        ) || use_.shader_read && !self.0.contains_key(&use_.surface.0.handle)
    }

    // Returns published shader reads, scoped acquires, and attachment acquires removed.
    pub(super) fn launch<'a>(
        &mut self,
        cmd: vk::CommandBuffer,
        uses: impl IntoIterator<Item = &'a ImageUse>,
        continue_rendering: bool,
    ) -> [u64; 3] {
        let mut work = [0; 3];
        for use_ in uses {
            let image = &use_.surface.0;
            let write = use_.writes();
            if continue_rendering && use_.attachment_only {
                // Attachment accesses are raster ordered inside one instance.
                work[2] += 1;
            } else if use_.shader_read && !self.0.contains_key(&image.handle) {
                work[0] += 1;
                // Preserve absence: the producer published only shader visibility.
                continue;
            } else if write || !self.reader_ready(use_) {
                let (stages, access) = if write {
                    work[1] += 1;
                    (use_.stages, use_.access)
                } else {
                    (
                        vk::PipelineStageFlags2::ALL_COMMANDS,
                        vk::AccessFlags2::MEMORY_READ,
                    )
                };
                image.barrier(cmd, false, stages, access);
            }
            self.0.insert(
                image.handle,
                if write {
                    Visibility::Written
                } else {
                    Visibility::AllReaders
                },
            );
        }
        work
    }

    pub(super) fn write(&mut self, image: vk::Image) {
        self.0.insert(image, Visibility::Written);
    }

    pub(super) fn copy_read(&mut self, image: vk::Image) {
        self.read(image, true);
    }

    pub(super) fn other_read(&mut self, image: vk::Image) {
        self.read(image, false);
    }

    fn read(&mut self, image: vk::Image, copy: bool) {
        let previous = self.0.get(&image).copied();
        let next = match previous {
            Some(ready @ (Visibility::AllReaders | Visibility::CopyReaders)) => ready,
            _ if copy => Visibility::CopyReaders,
            _ => Visibility::OtherReader,
        };
        self.0.insert(image, next);
    }

    pub(super) fn copied(&self, image: vk::Image) -> Option<Transfer> {
        matches!(
            self.0.get(&image),
            Some(Visibility::AllReaders | Visibility::CopyReaders)
        )
        .then_some(Transfer::Read)
    }
}
