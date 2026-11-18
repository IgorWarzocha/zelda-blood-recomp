//! Original direct-path predicates and local operand coordinates, never values.
use super::NativeRoot;
use shader::native::Stage;

#[derive(Clone, Copy)]
pub(in crate::native) enum NativeRootFallback {
    Deferred,
    Diagnostic,
    Nested,
    QueuedBank,
    ScalarBounds,
}

pub(in crate::native) fn cpu_owned_root_bank(stage: usize, bank: u8) -> bool {
    match bank {
        0 | 1 => true,
        2 => stage != Stage::Compute.nvn_index(),
        17 => stage != Stage::Geometry.nvn_index(),
        _ => false,
    }
}

#[derive(Default)]
pub(super) struct Operands {
    keys: Box<[(u8, u32)]>,
    failure: Option<NativeRootFallback>,
    scalar_access: u32,
}

impl Operands {
    pub(super) fn new<'a>(roots: impl Iterator<Item = &'a NativeRoot> + Clone) -> Self {
        let mut scalar_access = 0;
        for root in roots.clone() {
            // Keep the first unconditional rejection in original capture order.
            // A scalar check before it wins only for an access class that
            // still needs an extent proof at replay.
            let failure = if root.deferred.is_some() {
                Some(NativeRootFallback::Deferred)
            } else if root.receipt.is_some() {
                Some(NativeRootFallback::Diagnostic)
            } else if let Some(proof) = &root.proof {
                if proof.origin.path.depth != 0 {
                    Some(NativeRootFallback::Nested)
                } else if !cpu_owned_root_bank(root.stage, proof.origin.bank) {
                    Some(NativeRootFallback::QueuedBank)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(failure) = failure {
                return Self {
                    keys: Box::default(),
                    failure: Some(failure),
                    scalar_access,
                };
            }
            let Some(proof) = &root.proof else { continue };
            let origin = &proof.origin;
            if proof.leaf
                && root.declared
                && origin.extent.bytes != 0
                && origin
                    .extent
                    .displacement
                    .as_ref()
                    .is_some_and(|offset| !offset.terms.is_empty())
            {
                scalar_access |= root.access;
            }
        }
        let mut keys: Vec<_> = roots
            .filter_map(|root| root.proof.as_ref())
            .map(|proof| (proof.origin.bank, proof.origin.byte))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        Self {
            keys: keys.into_boxed_slice(),
            failure: None,
            scalar_access,
        }
    }

    pub(super) fn get(&self, unresolved: u32) -> Result<&[(u8, u32)], NativeRootFallback> {
        if self.scalar_access & !unresolved != 0 {
            return Err(NativeRootFallback::ScalarBounds);
        }
        if let Some(failure) = self.failure {
            return Err(failure);
        }
        Ok(&self.keys)
    }

    pub(super) fn scalar_operands(&self) -> Option<&[(u8, u32)]> {
        // Only scalar-bound rejection may be split. In particular, a scalar
        // predicate preceding an unconditional fallback does not qualify it.
        (self.failure.is_none() && self.scalar_access != 0).then_some(&self.keys)
    }

    pub(super) fn retained_bytes(&self) -> usize {
        self.keys.len() * std::mem::size_of::<(u8, u32)>()
    }
}
