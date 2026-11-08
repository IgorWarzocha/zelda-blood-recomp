//! Image creation and view selection.
//!
//! A 3D color image is always 2D-array compatible so a slice can be attached.
//! When the device can sample a 2D view of a 3D image, creation also sets that
//! flag and a 2D sample uses the first slice of one level.

mod flags;
mod view;

pub use flags::create_image;
pub use view::{resolve_view, ResolvedView, ViewRequest, ViewType, ViewUse};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceCaps {
    pub sampled_2d_view_of_3d: bool,
}

impl Default for DeviceCaps {
    fn default() -> Self {
        Self {
            sampled_2d_view_of_3d: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageKind {
    D1,
    D2,
    D3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageFlags(u32);

impl ImageFlags {
    pub const ARRAY_2D: Self = Self(32);
    pub const VIEW_2D: Self = Self(128);

    pub const fn new(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Image {
    pub kind: ImageKind,
    pub flags: ImageFlags,
    pub depth: u32,
    pub levels: u32,
    pub layers: u32,
}

#[derive(Debug, Default)]
pub(crate) struct ImageStore {
    images: Vec<Image>,
}

impl ImageStore {
    pub(crate) fn create(
        &mut self,
        kind: ImageKind,
        depth: u32,
        levels: u32,
        layers: u32,
        prior: ImageFlags,
        caps: &DeviceCaps,
    ) -> u64 {
        self.images
            .push(create_image(kind, depth, levels, layers, prior, caps));
        self.images.len() as u64
    }

    pub(crate) fn get(&self, id: u64) -> Option<&Image> {
        if id == 0 {
            return None;
        }
        self.images.get(id as usize - 1)
    }

    pub(crate) fn pop(&mut self) {
        self.images.pop();
    }
}

#[cfg(test)]
mod view_test;
