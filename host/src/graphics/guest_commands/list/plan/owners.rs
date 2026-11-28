//! A nested occurrence lends original sparse state owners, not merged values.
use super::*;

pub(in crate::graphics::guest_commands) struct LocalOwners {
    layers: Box<[Context]>,
    strides: texture_copy::Strides,
    stage_writes: u8,
}

impl LocalOwners {
    pub(super) fn append(base: Option<&Arc<Self>>, prefix: &Context) -> Self {
        let mut strides = base.map_or_else(Default::default, |base| base.strides);
        strides.merge(prefix.strides);
        let stage_writes =
            base.map_or(0, |base| base.stage_writes) | prefix.registers.patch.stage_writes_mask();
        let mut layers = Vec::with_capacity(1 + base.map_or(0, |b| b.layers.len()));
        layers.push(prefix.clone());
        if let Some(base) = base {
            layers.extend(base.layers.iter().cloned());
        }
        Self {
            layers: layers.into_boxed_slice(),
            strides,
            stage_writes,
        }
    }

    #[inline]
    pub(in crate::graphics::guest_commands) fn stage_writes(&self) -> u8 {
        self.stage_writes
    }

    #[inline]
    pub(in crate::graphics::guest_commands) fn layers(&self) -> std::slice::Iter<'_, Context> {
        self.layers.iter()
    }

    pub(super) fn strides(&self) -> texture_copy::Strides {
        self.strides
    }

    pub(super) fn full_patch(&self) -> Context {
        let mut iter = self.layers.iter().rev();
        let mut merged = iter.next().cloned().unwrap_or_default();
        for layer in iter {
            merged = merged.apply(layer);
        }
        merged
    }
}
