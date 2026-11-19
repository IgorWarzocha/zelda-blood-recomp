//! Admit a contained original object without solving exact invocation extrema.
use super::*;

impl Words<'_> {
    pub(super) fn enclosed_extent(
        &mut self,
        proof: &NativeRootProof,
        allocation: Range,
    ) -> Result<Option<Range>, Error> {
        let Some(displacement) = proof.origin.extent.displacement.as_ref() else {
            return Ok(None);
        };
        if displacement.terms.is_empty() {
            return Ok(None);
        }
        let mut failure = None;
        let offsets =
            displacement.evaluate_with(|expression| match self.enclosing_bounds(expression) {
                Ok(value) => value,
                Err(error) => {
                    failure = Some(error);
                    None
                }
            });
        if let Some(error) = failure {
            return Err(error);
        }
        // Only containment can accept a loose total enclosure. An overflowing,
        // unavailable or wider result must retain the exact original route,
        // including tighter bounds and its outside-allocation alternatives.
        Ok(offsets.and_then(|offsets| {
            window::covered(
                proof.pointer,
                proof.origin.extent.bytes,
                allocation,
                offsets,
            )
        }))
    }

    fn enclosing_bounds(
        &mut self,
        expression: &n::ScalarExpr,
    ) -> Result<Option<(u32, u32)>, Error> {
        // Keep the same total enclosure and validate every original queued
        // scalar dependency before reuse. Pointer, allocation and mapping
        // checks remain with the current consumer, as does exact fallback.
        self.evaluate_bounds(expression, bounds::Kind::Enclosure)
    }
}
