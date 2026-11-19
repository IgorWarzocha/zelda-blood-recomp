//! Link a typed stage's immutable descriptor rows once. Texel permissions can
//! depend on global access even for a null slot; leave those instructions live.
use super::*;

impl Plan {
    pub(super) fn resource_program(&self) -> &draw_stream::Relocations {
        self.relocations.get_or_init(|| {
            let mut program = draw_stream::Relocations::default();
            for (group, spec) in self.specializations().iter().enumerate() {
                for (element, entry) in self.image_entries(group).iter().enumerate() {
                    program.declare(
                        group,
                        element,
                        entry.attached.is_some() || spec.shape == n::ImageShape::Buffer,
                    );
                }
            }
            program
        })
    }

    pub(super) fn unlinked_table(&self) -> Vec<g::ImageBinding> {
        let mut table = Vec::with_capacity(self.image_map().len());
        for (group, spec) in self.specializations().iter().enumerate() {
            for (element, entry) in self.image_entries(group).iter().enumerate() {
                table.push(g::ImageBinding {
                    binding: spec.binding,
                    element: element as u32,
                    view: None,
                    sampler: None,
                    storage_write: Some(entry.access & n::ACCESS_WRITE != 0),
                });
            }
        }
        if let Some(spec) = self.samplers().first() {
            table.extend(
                (0..self.sampler_entries().len()).map(|element| g::ImageBinding {
                    binding: spec.binding,
                    element: element as u32,
                    view: None,
                    sampler: None,
                    storage_write: Some(false),
                }),
            );
        }
        table
    }
}
