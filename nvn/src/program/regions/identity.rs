//! Only fixed operands embedded by the retained primary qualify its identity.
//! Every changing input and original predicate is admitted by its fresh prefix.
use super::Region;
use crate::execute::GeneratedIdentity;
use std::sync::Arc;

pub(super) struct Identity {
    fixed: Arc<GeneratedIdentity>,
    conditional: bool,
}

impl Identity {
    pub fn retained_bytes(&self) -> u64 {
        let mut charges = Vec::new();
        self.fixed.charges(&mut charges);
        charges.sort_unstable_by_key(|(owner, _)| *owner);
        charges.dedup_by_key(|(owner, _)| *owner);
        charges.iter().map(|(_, bytes)| *bytes).sum()
    }

    pub fn capture(region: &Region<'_>) -> Option<Self> {
        Some(Self {
            fixed: region.launches[0].generated_identity()?.clone(),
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
        self.conditional == gate.is_some() && self.fixed.matches_proof(first)
    }
}
