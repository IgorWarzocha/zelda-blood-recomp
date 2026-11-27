//! A binding wrapper can expire while its original physical image roles survive.
//! Idle tapes retain weak image incarnations, never a Surface or byte authority.
use crate::execute::{ImageRole, ImageUse};
use std::sync::{Arc, Weak};

pub(super) struct Images {
    owner: Weak<[ImageUse]>,
    roles: Arc<[ImageRole]>,
}

impl Images {
    pub(super) fn capture(owner: &Arc<[ImageUse]>, roles: &Arc<[ImageRole]>) -> Self {
        Self {
            owner: Arc::downgrade(owner),
            roles: roles.clone(),
        }
    }

    pub(super) fn matches(&self, owner: &Arc<[ImageUse]>) -> bool {
        if std::ptr::eq(self.owner.as_ptr(), Arc::as_ptr(owner)) {
            return true;
        }
        self.roles.len() == owner.len()
            && self
                .roles
                .iter()
                .zip(owner.iter())
                .all(|(old, row)| old.matches(row))
    }

    pub(super) fn expired(&self) -> bool {
        self.roles.iter().any(ImageRole::expired)
    }

    pub(super) fn bytes(&self) -> usize {
        std::mem::size_of_val(self.roles.as_ref())
    }
}
