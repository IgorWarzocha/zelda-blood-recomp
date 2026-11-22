//! A qualified attachment store policy is fixed for the whole rendering instance.
use ash::vk;

#[derive(Clone, Copy)]
pub(crate) enum AttachmentSlot {
    Color(usize),
    Depth,
    Stencil,
}

impl AttachmentSlot {
    pub(crate) fn aspect(self) -> vk::ImageAspectFlags {
        match self {
            Self::Color(_) => vk::ImageAspectFlags::COLOR,
            Self::Depth => vk::ImageAspectFlags::DEPTH,
            Self::Stencil => vk::ImageAspectFlags::STENCIL,
        }
    }

    pub(crate) fn represented(self) -> bool {
        !matches!(self, Self::Color(slot) if slot >= u64::BITS as usize)
    }
}

/// Default is STORE. NONE is installed only after all physical aliases of the
/// admitted launch have been merged and no writer can touch the target image.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AttachmentStores {
    colors_none: u64,
    depth_none: bool,
    stencil_none: bool,
}

impl AttachmentStores {
    pub(crate) fn retain_readonly(&mut self, slot: AttachmentSlot) {
        match slot {
            AttachmentSlot::Color(slot) if slot < u64::BITS as usize => {
                self.colors_none |= 1u64 << slot;
            }
            AttachmentSlot::Depth => self.depth_none = true,
            AttachmentSlot::Stencil => self.stencil_none = true,
            _ => {}
        }
    }

    pub(crate) fn op(self, slot: AttachmentSlot) -> vk::AttachmentStoreOp {
        let none = match slot {
            AttachmentSlot::Color(slot) => {
                slot < u64::BITS as usize && self.colors_none & (1u64 << slot) != 0
            }
            AttachmentSlot::Depth => self.depth_none,
            AttachmentSlot::Stencil => self.stencil_none,
        };
        if none {
            vk::AttachmentStoreOp::NONE
        } else {
            vk::AttachmentStoreOp::STORE
        }
    }

    pub(crate) fn none_counts(self) -> [u64; 3] {
        [
            u64::from(self.colors_none.count_ones()),
            u64::from(self.depth_none),
            u64::from(self.stencil_none),
        ]
    }
}
