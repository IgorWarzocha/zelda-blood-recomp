//! A binding wrapper can expire while its original physical image roles survive.
//! Idle tapes retain weak image incarnations, never a Surface or byte authority.
use crate::execute::ImageRole;
use std::sync::Arc;

pub(super) struct Images {
    roles: Arc<[ImageRole]>,
}

impl Images {
    pub(super) fn capture(roles: &Arc<[ImageRole]>) -> Self {
        Self {
            roles: roles.clone(),
        }
    }

    pub(super) fn matches(&self, roles: &Arc<[ImageRole]>) -> bool {
        Arc::ptr_eq(&self.roles, roles) || self.roles.as_ref() == roles.as_ref()
    }

    pub(super) fn expired(&self) -> bool {
        self.roles.iter().any(ImageRole::expired)
    }

    pub(super) fn bytes(&self) -> usize {
        std::mem::size_of_val(self.roles.as_ref())
    }
}
