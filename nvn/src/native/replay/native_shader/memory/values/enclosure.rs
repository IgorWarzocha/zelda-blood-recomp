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
        if let Some(bounds) = self.retained_bounds(expression)? {
            return Ok(bounds);
        }
        let mut evaluator = std::mem::replace(
            &mut self.evaluator,
            n::ScalarEvaluator::new(self.groups.unwrap_or([0; 3]), self.info.local_size),
        );
        let mut failure = None;
        let bounds =
            evaluator.enclosing(expression, &mut |bank, byte| match self.word(bank, byte) {
                Ok(value) => value,
                Err(error) => {
                    failure = Some(error);
                    None
                }
            });
        self.evaluator = evaluator;
        if let Some(error) = failure {
            return Err(error);
        }
        // Enclosures never become retained exact facts or singleton image
        // handles. Their queued words and DAG memoization live for this attempt.
        Ok(bounds)
    }
}
