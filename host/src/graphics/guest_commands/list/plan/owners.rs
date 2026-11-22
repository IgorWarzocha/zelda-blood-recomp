//! A compiled projection retains original patch owners, never merged state.
use super::*;
use crate::graphics::guest_commands::bindings::BindingOwners;

#[derive(Default)]
pub(super) struct LocalOwners {
    pub patches: Arc<[Context]>,
    pub graphics: Arc<[Arc<Graphics>]>,
    pub bindings: BindingOwners,
    pub strides: texture_copy::Strides,
    pub inputs_index: usize,
}

impl LocalOwners {
    pub fn append(base: &Self, prefix: &Context, inputs_index: usize) -> Self {
        let patches: Arc<[_]> = base
            .patches
            .iter()
            .cloned()
            .chain(std::iter::once(prefix.clone()))
            .collect();
        let graphics = patches.iter().map(|patch| patch.graphics.clone()).collect();
        let bindings = BindingOwners::new(patches.clone());
        let mut strides = base.strides;
        strides.merge(prefix.strides);
        Self {
            patches,
            graphics,
            bindings,
            strides,
            inputs_index,
        }
    }

    /// Only an opaque child call requires complete incoming state.
    /// Resolve deferred values after all writes, so overwritten inputs retain
    /// the same failure behaviour as the original composed patch.
    pub fn materialize(
        &self,
        incoming: &Context,
        values: &BTreeMap<u64, u64>,
    ) -> Result<Context, BootFault> {
        let mut result = self
            .patches
            .iter()
            .fold(incoming.clone(), |state, patch| state.apply(patch));
        if !values.is_empty() {
            Registers::resolve(&mut result.registers, values)?;
        }
        Ok(result)
    }
}
