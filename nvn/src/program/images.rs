//! Reader visibility is a stage-specific proof. A transfer acquire does not
//! publish the same bytes to shader or attachment readers.
use crate::{Surface, execute::ImageUse, surface::Transfer};
use ash::vk;
use platform::fast_hash::FastHashMap;

#[derive(Clone, Copy)]
enum Visibility {
    AllReaders,
    CopyReaders,
    OtherReader,
    Written,
}

#[derive(Default)]
pub(super) struct Images {
    visibility: FastHashMap<vk::Image, Visibility>,
    // A later read changes visibility, never the earlier release obligation.
    writes: FastHashMap<vk::Image, Surface>,
    seeds: FastHashMap<vk::Image, Surface>,
}

impl Images {
    pub(super) fn written(&self, image: vk::Image) -> bool {
        matches!(self.visibility.get(&image), Some(Visibility::Written))
    }

    pub(super) fn reader_ready(&self, use_: &ImageUse) -> bool {
        matches!(
            self.visibility.get(&use_.surface.0.handle),
            Some(Visibility::AllReaders)
        ) || use_.shader_read && !self.visibility.contains_key(&use_.surface.0.handle)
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
            // Publication belongs to this original admission, including the
            // shader-reader fast path that intentionally preserves absence.
            self.seed(&use_.surface);
            if write {
                self.publish(&use_.surface);
            }
            if continue_rendering && use_.attachment_only {
                // Attachment accesses are raster ordered inside one instance.
                work[2] += 1;
                self.visibility.insert(
                    image.handle,
                    if write {
                        Visibility::Written
                    } else {
                        Visibility::AllReaders
                    },
                );
                continue;
            }
            use std::collections::hash_map::Entry;
            match self.visibility.entry(image.handle) {
                Entry::Vacant(slot) if !write && use_.shader_read => {
                    work[0] += 1;
                    // Preserve absence: the producer published only shader visibility.
                    drop(slot);
                }
                Entry::Vacant(slot) => {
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
                    slot.insert(if write {
                        Visibility::Written
                    } else {
                        Visibility::AllReaders
                    });
                }
                Entry::Occupied(mut slot) => {
                    let ready = matches!(slot.get(), Visibility::AllReaders);
                    if write || !ready {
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
                        slot.insert(if write {
                            Visibility::Written
                        } else {
                            Visibility::AllReaders
                        });
                    } else {
                        slot.insert(Visibility::AllReaders);
                    }
                }
            }
        }
        work
    }

    pub(super) fn seed(&mut self, surface: &Surface) {
        if surface.pending_seed().is_some() {
            self.seeds
                .entry(surface.0.handle)
                .or_insert_with(|| surface.clone());
        }
    }

    fn publish(&mut self, surface: &Surface) {
        self.writes
            .entry(surface.0.handle)
            .or_insert_with(|| surface.clone());
    }

    pub(super) fn initialize(&mut self, surface: &Surface) {
        // Explicit initializers and retained publications own their seed cuts.
        self.publish(surface);
        self.visibility
            .insert(surface.0.handle, Visibility::Written);
    }

    pub(super) fn write(&mut self, surface: &Surface) {
        self.seed(surface);
        self.initialize(surface);
    }

    pub(super) fn copy_read(&mut self, surface: &Surface) {
        self.read(surface, true);
    }

    pub(super) fn other_read(&mut self, surface: &Surface) {
        self.read(surface, false);
    }

    fn read(&mut self, surface: &Surface, copy: bool) {
        self.seed(surface);
        let image = surface.0.handle;
        let previous = self.visibility.get(&image).copied();
        let next = match previous {
            Some(ready @ (Visibility::AllReaders | Visibility::CopyReaders)) => ready,
            _ if copy => Visibility::CopyReaders,
            _ => Visibility::OtherReader,
        };
        self.visibility.insert(image, next);
    }

    pub(super) fn copied(&self, image: vk::Image) -> Option<Transfer> {
        matches!(
            self.visibility.get(&image),
            Some(Visibility::AllReaders | Visibility::CopyReaders)
        )
        .then_some(Transfer::Read)
    }

    pub(super) fn writes(&self) -> impl Iterator<Item = &Surface> {
        self.writes.values()
    }

    pub(super) fn finish(self) -> (impl Iterator<Item = Surface>, impl Iterator<Item = Surface>) {
        (self.writes.into_values(), self.seeds.into_values())
    }
}
