//! The compiled local is the original sparse state with nested overrides applied.
//! Queue state remains a separate live operand for every execution.
use super::*;

pub(super) struct LocalOwners {
    pub context: Context,
}

impl LocalOwners {
    pub fn append(base: Option<&Self>, prefix: &Context) -> Self {
        Self {
            // Ordinary launches already have their recorder's final sparse
            // patch. Only a nested call composes another immutable local.
            context: base.map_or_else(|| prefix.clone(), |base| base.context.apply(prefix)),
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
