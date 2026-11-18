//! Shared live validation for keyed, queue-local and operation-local plans.
use super::*;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Generation {
    pub(super) definitions: u64,
    pub(super) mappings: u64,
}

impl Generation {
    pub(super) fn read(runtime: &Runtime) -> Result<Self, Error> {
        Ok(Self {
            definitions: runtime.descriptors.generation(),
            mappings: runtime.pool_catalog()?.mapping_generation(),
        })
    }

    pub(super) fn rejection(
        self,
        runtime: &Runtime,
        plan: &Plan,
        original: Self,
    ) -> Result<Option<Miss>, Error> {
        let changed = plan.dependencies.changed(
            runtime,
            original.definitions != self.definitions,
            original.mappings != self.mappings,
        )?;
        Ok(match changed {
            Some(dependencies::Changed::Definitions) => Some(Miss::Definitions),
            Some(dependencies::Changed::Mappings) => Some(Miss::Mappings),
            None if !plan.dependencies.validate(runtime)? => Some(Miss::Null),
            None if Self::read(runtime)? != self => Some(Miss::Race),
            None => None,
        })
    }
}
