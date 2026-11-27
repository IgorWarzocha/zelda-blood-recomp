//! A nested occurrence lends original sparse state owners, not merged values.
use super::*;

pub(in crate::graphics::guest_commands) struct LocalOwners {
    patch: Context,
    parent: Option<Arc<Self>>,
    strides: texture_copy::Strides,
}

impl LocalOwners {
    pub(super) fn append(base: Option<&Arc<Self>>, prefix: &Context) -> Self {
        let mut strides = base.map_or_else(Default::default, |base| base.strides);
        strides.merge(prefix.strides);
        Self {
            patch: prefix.clone(),
            parent: base.cloned(),
            strides,
        }
    }

    pub(in crate::graphics::guest_commands) fn layers(&self) -> impl Iterator<Item = &Context> {
        std::iter::successors(Some(self), |&layer| layer.parent.as_deref())
            .map(|layer| &layer.patch)
    }

    pub(super) fn strides(&self) -> texture_copy::Strides {
        self.strides
    }

    pub(super) fn full_patch(&self) -> Context {
        self.parent.as_ref().map_or_else(
            || self.patch.clone(),
            |parent| parent.full_patch().apply(&self.patch),
        )
    }
}
