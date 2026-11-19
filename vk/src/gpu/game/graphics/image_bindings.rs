//! Immutable ordered descriptor inputs. Identity proves structure, never admission.
use super::{ImageBinding, descriptors::recipe::Prepared};
use std::{
    ops::Deref,
    sync::{Arc, Mutex},
};

#[derive(Clone, Default)]
pub struct ImageBindings(Arc<Bindings>);

#[derive(Default)]
struct Bindings {
    entries: Vec<ImageBinding>,
    prepared: Mutex<Option<(u64, Arc<Prepared>)>>,
}

impl From<Vec<ImageBinding>> for ImageBindings {
    fn from(entries: Vec<ImageBinding>) -> Self {
        Self(Arc::new(Bindings {
            entries,
            prepared: Mutex::default(),
        }))
    }
}

impl Deref for ImageBindings {
    type Target = [ImageBinding];
    fn deref(&self) -> &Self::Target {
        &self.0.entries
    }
}

impl<'a> IntoIterator for &'a ImageBindings {
    type Item = &'a ImageBinding;
    type IntoIter = std::slice::Iter<'a, ImageBinding>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl ImageBindings {
    /// The immutable program supplies its null/static template only at first
    /// link. Warm commands patch individual live slots, keeping the original
    /// prepared descriptor owner when none changed.
    pub fn relocate(&self, cold: impl FnOnce() -> Vec<ImageBinding>) -> ImageBindingUpdate {
        ImageBindingUpdate {
            previous: self.clone(),
            changed: self.is_empty().then(cold),
        }
    }

    pub(super) fn owns(&self, entries: &[ImageBinding]) -> bool {
        self.len() == entries.len() && self.as_ptr() == entries.as_ptr()
    }

    pub(super) fn prepared(&self) -> Option<(u64, Arc<Prepared>)> {
        self.0
            .prepared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub(super) fn retain(&self, liveness: u64, prepared: Arc<Prepared>) {
        *self.0.prepared.lock().unwrap_or_else(|p| p.into_inner()) = Some((liveness, prepared));
    }
}

pub struct ImageBindingUpdate {
    previous: ImageBindings,
    changed: Option<Vec<ImageBinding>>,
}

impl ImageBindingUpdate {
    pub fn set(&mut self, index: usize, binding: ImageBinding) {
        if let Some(entries) = &mut self.changed {
            entries[index] = binding;
        } else if self.previous[index] != binding {
            let mut entries = self.previous.to_vec();
            entries[index] = binding;
            self.changed = Some(entries);
        }
    }

    pub fn finish(self) -> ImageBindings {
        self.changed.map(Into::into).unwrap_or(self.previous)
    }
}

/// One last combination per native draw recipe, protected by its stage owners.
#[derive(Default)]
pub struct ImageBindingGroups {
    owners: Vec<ImageBindings>,
    combined: ImageBindings,
}

impl ImageBindingGroups {
    pub fn get<'a>(
        &mut self,
        groups: impl ExactSizeIterator<Item = &'a ImageBindings> + Clone,
    ) -> ImageBindings {
        if self.owners.len() != groups.len()
            || !self
                .owners
                .iter()
                .zip(groups.clone())
                .all(|(a, b)| Arc::ptr_eq(&a.0, &b.0))
        {
            self.combined = groups
                .clone()
                .flat_map(|g| g.iter().copied())
                .collect::<Vec<_>>()
                .into();
            self.owners = groups.cloned().collect();
        }
        self.combined.clone()
    }
}
