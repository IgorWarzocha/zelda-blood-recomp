//! A compiled projection retains original patch owners, never merged state.
use super::*;

#[derive(Default)]
pub(super) struct LocalOwners {
    pub patches: Box<[Context]>,
    pub graphics: Arc<[Arc<Graphics>]>,
}

impl LocalOwners {
    pub fn append(base: &Self, prefix: &Context) -> Self {
        let patches: Box<[_]> = base
            .patches
            .iter()
            .cloned()
            .chain(std::iter::once(prefix.clone()))
            .collect();
        let graphics = patches.iter().map(|patch| patch.graphics.clone()).collect();
        Self { patches, graphics }
    }

    /// Only an opaque call or unsupported encoder requires complete state.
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
