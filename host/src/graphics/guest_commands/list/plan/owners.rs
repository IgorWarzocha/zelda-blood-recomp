//! The compiled local is the original sparse state with nested overrides applied.
//! Queue state remains a separate live operand for every execution.
use super::*;

#[derive(Default)]
pub(super) struct LocalOwners {
    pub context: Context,
    pub inputs_index: Option<usize>,
}

impl LocalOwners {
    pub fn append(base: &Self, prefix: &Context, inputs_index: usize) -> Self {
        Self {
            // Ordinary launches already have their recorder's final sparse
            // patch. Only a nested call composes another immutable local.
            context: if base.inputs_index.is_some() {
                base.context.apply(prefix)
            } else {
                prefix.clone()
            },
            inputs_index: Some(inputs_index),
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
        incoming.applied(&self.context, values)
    }
}
