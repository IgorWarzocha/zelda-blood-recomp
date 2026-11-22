//! Only fixed operands embedded by the retained primary qualify its identity.
//! Every changing input and original predicate is admitted by its fresh prefix.
use super::Region;
use crate::execute::GeneratedIdentity;

pub(super) struct Identity {
    fixed: GeneratedIdentity,
    conditional: bool,
}

impl Identity {
    pub fn capture(region: &Region<'_>) -> Option<Self> {
        Some(Self {
            fixed: region.launches[0].generated_identity()?,
            conditional: region.gate.is_some(),
        })
    }

    pub fn matches_inputs(
        &self,
        first: &crate::execute::Launch,
        gate: Option<&crate::predicate::Gate>,
    ) -> bool {
        // The command embeds this generated slot's stable predicate word.
        // Its current source word is copied by the ordered fresh predecessor.
        self.conditional == gate.is_some() && self.fixed.matches(first)
    }
}
