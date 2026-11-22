//! A draw procedure retains its original installed executable directly.
use super::*;

#[derive(Default)]
pub(in crate::graphics::guest_commands::render) struct Retained {
    last: Option<(Key, Installed)>,
}

impl Retained {
    pub(super) fn get(&self, key: &Key) -> Option<&Installed> {
        let (old, installed) = self.last.as_ref()?;
        (old.stages == key.stages
            && old.fixed == key.fixed
            && (Arc::ptr_eq(&old.descriptors, &key.descriptors)
                || old.descriptors == key.descriptors)
            && (Arc::ptr_eq(&old.colors, &key.colors) || old.colors == key.colors)
            && match (&old.fetch, &key.fetch) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
                (None, None) => true,
                _ => false,
            })
        .then_some(installed)
    }

    pub(super) fn install(&mut self, key: Key, installed: Installed) {
        self.last = Some((key, installed));
    }
}
