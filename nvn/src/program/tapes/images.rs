//! A binding wrapper can expire while its original physical image roles survive.
//! Idle tapes retain weak image incarnations, never a Surface or byte authority.
use crate::{WeakSurface, execute::ImageUse};
use ash::vk::{AccessFlags2, PipelineStageFlags2};
use std::sync::{Arc, Weak};

pub(super) struct Images {
    owner: Weak<[ImageUse]>,
    roles: Box<[Role]>,
}

struct Role {
    image: WeakSurface,
    stages: PipelineStageFlags2,
    access: AccessFlags2,
    shader_read: bool,
    attachment_only: bool,
    guest_write: bool,
}

impl Images {
    pub(super) fn capture(owner: &Arc<[ImageUse]>) -> Self {
        Self {
            owner: Arc::downgrade(owner),
            roles: owner
                .iter()
                .map(|row| Role {
                    image: row.surface.downgrade(),
                    stages: row.stages,
                    access: row.access,
                    shader_read: row.shader_read,
                    attachment_only: row.attachment_only,
                    guest_write: row.guest_write,
                })
                .collect(),
        }
    }

    pub(super) fn matches(&self, owner: &Arc<[ImageUse]>) -> bool {
        if std::ptr::eq(self.owner.as_ptr(), Arc::as_ptr(owner)) {
            return true;
        }
        self.roles.len() == owner.len()
            && self.roles.iter().zip(owner.iter()).all(|(old, row)| {
                old.image.matches(&row.surface)
                    && old.stages == row.stages
                    && old.access == row.access
                    && old.shader_read == row.shader_read
                    && old.attachment_only == row.attachment_only
                    && old.guest_write == row.guest_write
            })
    }

    pub(super) fn expired(&self) -> bool {
        self.roles.iter().any(|role| !role.image.is_live())
    }

    pub(super) fn bytes(&self) -> usize {
        std::mem::size_of_val(self.roles.as_ref())
    }
}
