//! Resolve complete bounded selectors through ordinary queued scalar authority.
use super::super::super::images::{HandleSelection, MAX_HANDLES};
use super::*;
use crate::native::replay::image_receipt::Reason;

impl<'a> Words<'a> {
    pub(in crate::native::replay::native_shader) fn image_inputs(
        &mut self,
        inputs: &'a super::super::super::images::HandleRead<'a>,
    ) {
        self.image_inputs = Some(inputs);
    }

    pub(in crate::native::replay::native_shader) fn image_handle(
        &mut self,
        fact: &n::ImageHandleSource,
    ) -> Result<Result<HandleSelection, Reason>, Error> {
        self.image_rejection = None;
        let Some(inputs) = self.image_inputs else {
            return Ok(Err(Reason::NoProof));
        };
        if !inputs.current(self.executor, self.runtime)? {
            return Ok(Err(Reason::StaleProof));
        }
        let selection = match &fact.value {
            n::ImageHandleValue::Scalar(expression) => {
                let Some(values) = self.selected_image_values(expression)? else {
                    return Ok(Err(self
                        .image_rejection
                        .unwrap_or(Reason::ScalarUnavailable)));
                };
                HandleSelection::selected(values).ok_or(Reason::ScalarUnavailable)
            }
            n::ImageHandleValue::Loaded(origin) => {
                self.loaded_image_handles(origin, fact.word_offset)?
            }
        };
        if !inputs.current(self.executor, self.runtime)? {
            return Ok(Err(Reason::StaleProof));
        }
        Ok(selection)
    }

    pub(in crate::native::replay::native_shader) fn image_constant(
        &mut self,
        bank: u8,
        byte: u32,
    ) -> Result<Result<HandleSelection, Reason>, Error> {
        self.image_rejection = None;
        let Some(inputs) = self.image_inputs else {
            return Ok(Err(Reason::NoProof));
        };
        if !inputs.current(self.executor, self.runtime)? {
            return Ok(Err(Reason::StaleProof));
        }
        let value = self.word(bank, byte)?;
        if !inputs.current(self.executor, self.runtime)? {
            return Ok(Err(Reason::StaleProof));
        }
        Ok(value
            .map(HandleSelection::Known)
            .ok_or_else(|| self.image_rejection.unwrap_or(Reason::WordUnavailable)))
    }

    fn loaded_image_handles(
        &mut self,
        origin: &n::GlobalRoot,
        word_offset: u32,
    ) -> Result<Result<HandleSelection, Reason>, Error> {
        let width = u64::from(origin.extent.bytes);
        if origin.path.depth != 0
            || !matches!(width, 4 | 8 | 16)
            || !word_offset.is_multiple_of(4)
            || word_offset
                .checked_add(4)
                .is_none_or(|end| end > origin.extent.bytes)
            || origin.access != n::ACCESS_READ
        {
            return Ok(Err(Reason::UnsupportedLoad));
        }
        let Some(displacement) = &origin.extent.displacement else {
            return Ok(Err(Reason::UnsupportedLoad));
        };
        let Some(offsets) = self.selected_image_offsets(displacement)? else {
            return Ok(Err(self.image_rejection.unwrap_or(Reason::Displacement)));
        };
        let Some(pointer) = self.pointer_origin(origin)? else {
            return Ok(Err(self
                .image_rejection
                .unwrap_or(Reason::PointerUnavailable)));
        };
        let mut addresses = Vec::with_capacity(offsets.len());
        for offset in offsets {
            let Some(base) = pointer.checked_add_signed(offset).filter(|address| {
                address.is_multiple_of(4) && address.checked_add(width).is_some()
            }) else {
                return Ok(Err(Reason::InvalidAddress));
            };
            // Qualify the original vector footprint; the ordered discovery
            // only needs the single lane that supplies the texture handle.
            if width > 4
                && let Some(inputs) = self.image_inputs
                && let Some(reason) = inputs.rejection(
                    self.executor,
                    self.runtime,
                    Range {
                        address: base,
                        size: width,
                    },
                )?
            {
                return Ok(Err(reason));
            }
            addresses.push(base + u64::from(word_offset));
        }
        let mut selected = Vec::with_capacity(addresses.len());
        let mut complete = true;
        // Sparse offsets come from the complete scalar set, never an inferred
        // stride between interval endpoints. Missing eligible GPU words gather
        // into the ordinary single ordered discovery batch before this draw.
        for address in addresses {
            match self.scalar_bytes::<4>(Range { address, size: 4 })? {
                Some(bytes) => selected.push(u32::from_le_bytes(bytes)),
                None => complete = false,
            }
        }
        Ok(if complete {
            HandleSelection::selected(selected).ok_or(Reason::WordUnavailable)
        } else {
            Err(self.image_rejection.unwrap_or(Reason::WordUnavailable))
        })
    }

    fn selected_image_values(
        &mut self,
        expression: &n::ScalarExpr,
    ) -> Result<Option<Vec<u32>>, Error> {
        if let Some(Some((min, max))) = self.retained_bounds(expression, bounds::Kind::Exact)?
            && min == max
        {
            return Ok(Some(vec![min]));
        }
        let mut evaluator = std::mem::replace(
            &mut self.evaluator,
            n::ScalarEvaluator::new(self.groups.unwrap_or([0; 3]), self.info.local_size),
        );
        let mut failure = None;
        let mut inputs = Vec::new();
        let selected =
            evaluator.finite_values(expression, MAX_HANDLES, &mut |bank, byte| match self
                .word(bank, byte)
            {
                Ok(value) => {
                    inputs.push((bank, byte, value));
                    value
                }
                Err(error) => {
                    failure = Some(error);
                    None
                }
            });
        self.evaluator = evaluator;
        if let Some(error) = failure {
            return Err(error);
        }
        if let Some(selected) = selected {
            if let [value] = selected.as_slice() {
                // A complete singleton set proves the exact bound. Keep only
                // that fact in the existing dependency-checked scalar cache;
                // multi-value supersets do not replace exact bound analysis.
                inputs.sort_unstable();
                inputs.dedup();
                self.bounds.insert(
                    expression.runtime_identity(),
                    bounds::Kind::Exact,
                    bounds::Fact {
                        _expression: expression.clone(),
                        inputs,
                        bounds: Some((*value, *value)),
                    },
                );
                self.bounds.record(false);
            }
            return Ok(Some(selected));
        }
        // Preserve the original exact evaluator's correlated singleton proofs.
        // A small complete interval is also safe, but never truncate a wide one.
        let Some((min, max)) = self.bounds(expression)? else {
            return Ok(None);
        };
        if max
            .checked_sub(min)
            .is_none_or(|width| width >= MAX_HANDLES as u32)
        {
            self.image_rejection.get_or_insert(Reason::NonSingleton);
            return Ok(None);
        }
        Ok(Some((min..=max).collect()))
    }

    fn selected_image_offsets(
        &mut self,
        displacement: &n::GlobalDisplacement,
    ) -> Result<Option<Vec<i64>>, Error> {
        let mut offsets = vec![displacement.constant];
        for term in displacement.terms.iter() {
            let Some(values) = self.selected_image_values(term)? else {
                return Ok(None);
            };
            let mut sums = std::collections::BTreeSet::new();
            // At most 64x64 sums per term, with at most four terms. Independent
            // combinations are a superset when scalar terms are correlated.
            for offset in &offsets {
                for &value in &values {
                    let Some(sum) = offset.checked_add(i64::from(value)) else {
                        return Ok(None);
                    };
                    sums.insert(sum);
                    if sums.len() > MAX_HANDLES {
                        return Ok(None);
                    }
                }
            }
            offsets = sums.into_iter().collect();
        }
        Ok(Some(offsets))
    }
}
