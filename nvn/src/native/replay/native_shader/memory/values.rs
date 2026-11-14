//! Scalar proofs consume immutable queued bytes, never a later CPU arena.
use super::*;
use crate::native::asynchronous::NativeRootProof;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Proof {
    Covered,
    MissingInputs,
    PointerChanged,
    UnboundedOffset,
    OutsideAllocation,
}

pub(super) struct Words<'a> {
    executor: &'a Executor,
    runtime: &'a Runtime,
    source: &'a n::Source,
    info: n::ProgramInfo,
    groups: Option<[u32; 3]>,
    driver: Option<Vec<u8>>,
    cached: HashMap<(u8, u32), Option<u32>>,
    ranges: HashMap<usize, Option<(u32, u32)>>,
    bounds: bounds::Bounds,
    evaluator: n::ScalarEvaluator,
    missing: Vec<Range>,
}

impl<'a> Words<'a> {
    pub(super) fn new(
        executor: &'a Executor,
        runtime: &'a Runtime,
        source: &'a n::Source,
        info: n::ProgramInfo,
        groups: Option<[u32; 3]>,
        bounds: bounds::Bounds,
    ) -> Self {
        Self {
            executor,
            runtime,
            source,
            info,
            groups,
            driver: None,
            cached: HashMap::new(),
            ranges: HashMap::new(),
            bounds,
            evaluator: n::ScalarEvaluator::new(groups.unwrap_or([0; 3]), info.local_size),
            missing: Vec::new(),
        }
    }

    pub(super) fn into_bounds(self) -> bounds::Bounds {
        self.bounds
    }

    pub(super) fn take_missing(&mut self) -> Vec<Range> {
        std::mem::take(&mut self.missing)
    }

    pub(super) fn discovered_range(
        &mut self,
        pointer: u64,
        origin: &n::GlobalRoot,
    ) -> Result<Option<Range>, Error> {
        if let Some(displacement) = &origin.extent.displacement
            && origin.extent.bytes != 0
        {
            if let Some(offsets) = self.displacement_bounds(displacement)? {
                let start = pointer.checked_add_signed(offsets.min);
                let end = pointer
                    .checked_add_signed(offsets.max)
                    .and_then(|last| last.checked_add(u64::from(origin.extent.bytes)));
                let Some((address, end)) = start.zip(end).filter(|(start, end)| start < end) else {
                    return Ok(None);
                };
                // Coverage belongs to this consumer's bytes, not unrelated
                // holes between its leaf and the end of the allocation.
                return self.available_range(
                    Range {
                        address,
                        size: end - address,
                    },
                    true,
                );
            }
        }
        let stage = self.info.stage.nvn_index();
        let declared = self.executor.ubos[stage]
            .iter()
            .chain(&self.executor.ssbos[stage])
            .copied()
            .filter(|range| {
                pointer
                    .checked_sub(range.address)
                    .is_some_and(|offset| offset < range.size)
            })
            .min_by_key(|range| range.size);
        let range = if let Some(range) = declared {
            range
        } else {
            let Ok(span) = self.runtime.gpu_contiguous(pointer) else {
                return Ok(None);
            };
            Range {
                address: pointer,
                size: span.size,
            }
        };
        self.available_range(range, false)
    }

    fn available_range(&self, range: Range, checkpoint: bool) -> Result<Option<Range>, Error> {
        let Ok(pool) = self.runtime.gpu_pool(range.address) else {
            return Ok(None);
        };
        if range
            .address
            .checked_sub(pool.base)
            .and_then(|offset| offset.checked_add(range.size))
            .is_none_or(|end| end > pool.size)
        {
            return Ok(None);
        }
        let available = if checkpoint {
            self.complete_queued_range(range)
        } else {
            self.executor
                .queued_candidate_available(self.runtime, range)
        };
        match available {
            Ok(available) => Ok(available.then_some(range)),
            Err(error) if unavailable_memory(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn complete_queued_range(&self, range: Range) -> Result<bool, Error> {
        if self
            .executor
            .queued_candidate_available(self.runtime, range)?
        {
            return Ok(true);
        }
        for missing in self
            .executor
            .queued_missing_cpu_ranges(self.runtime, range)?
        {
            if !self.runtime.capture_unchanged_queued_target(missing)? {
                return Ok(false);
            }
        }
        self.executor
            .queued_candidate_available(self.runtime, range)
    }

    fn scalar_bytes<const N: usize>(&mut self, range: Range) -> Result<Option<[u8; N]>, Error> {
        let cpu = match self.executor.queued_cpu_bytes::<N>(self.runtime, range) {
            Ok(bytes) => bytes,
            Err(error) if unavailable_memory(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        if cpu.is_some() {
            return Ok(cpu);
        }
        if self.complete_queued_range(range)?
            && let Some(bytes) = self.executor.queued_cpu_bytes::<N>(self.runtime, range)?
        {
            return Ok(Some(bytes));
        }
        let gpu = self
            .executor
            .native_pointer_bytes::<N>(self.runtime, range)?;
        if gpu.is_none() {
            self.missing.push(range);
        }
        Ok(gpu)
    }

    pub(super) fn candidate_available(
        &self,
        proof: &NativeRootProof,
        range: Range,
    ) -> Result<bool, Error> {
        let Ok(pool) = self.runtime.gpu_pool(range.address) else {
            return Ok(false);
        };
        if pool.serial != proof.pool.serial || pool.generation != proof.pool.generation {
            return Ok(false);
        }
        // An opaque GPU pointer does not invalidate a captured allocation
        // alternative. Its bytes still require complete immutable CPU inputs
        // or ordered GPU owners; an unowned hole must not read a later arena.
        self.executor
            .queued_candidate_available(self.runtime, range)
    }

    fn word(&mut self, bank: u8, byte: u32) -> Result<Option<u32>, Error> {
        if !byte.is_multiple_of(4) {
            return Ok(None);
        }
        if let Some(value) = self.cached.get(&(bank, byte)) {
            return Ok(*value);
        }
        let value = self.read(bank, byte)?;
        self.cached.insert((bank, byte), value);
        Ok(value)
    }

    fn read(&mut self, bank: u8, byte: u32) -> Result<Option<u32>, Error> {
        let at = byte as usize;
        let scalar = |data: &[u8], at: usize| {
            data.get(at..at.checked_add(4)?)
                .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
        };
        let stage = self.info.stage.nvn_index();
        match bank {
            0 if self.info.stage == n::Stage::Compute && (4..16).contains(&byte) => Ok(self
                .groups
                .and_then(|groups| groups.get((at - 4) / 4).copied())),
            0 => {
                if self.driver.is_none() {
                    self.driver = Some(self.executor.native_driver(self.info)?);
                }
                Ok(scalar(self.driver.as_ref().unwrap(), at))
            }
            1 => {
                if byte
                    .checked_add(4)
                    .is_none_or(|end| end > self.info.constants_bytes)
                {
                    return Ok(None);
                }
                Ok((self.info.constants_offset as usize)
                    .checked_add(at)
                    .and_then(|at| scalar(self.source.code(), at)))
            }
            2 if self.info.stage != n::Stage::Compute => {
                Ok(scalar(&self.executor.native_texture_bank(stage), at))
            }
            17 if stage != 2 => Ok(scalar(&bytes(self.executor.roots[stage][0]), at)),
            3..=17 => {
                let range = self.executor.ubos[stage][usize::from(bank) - 3];
                if range.address == 0
                    || u64::from(byte)
                        .checked_add(4)
                        .is_none_or(|end| end > range.size)
                {
                    return Ok(None);
                }
                let range = Range {
                    address: range
                        .address
                        .checked_add(u64::from(byte))
                        .ok_or(Error::Argument)?,
                    size: 4,
                };
                Ok(self.scalar_bytes::<4>(range)?.map(u32::from_le_bytes))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn pointer(&mut self, proof: &NativeRootProof) -> Result<Option<u64>, Error> {
        self.pointer_origin(&proof.origin)
    }

    pub(super) fn pointer_origin(&mut self, origin: &n::GlobalRoot) -> Result<Option<u64>, Error> {
        let Some(high_byte) = origin.byte.checked_add(4) else {
            return Ok(None);
        };
        let (Some(low), Some(high)) = (
            self.word(origin.bank, origin.byte)?,
            self.word(origin.bank, high_byte)?,
        ) else {
            return Ok(None);
        };
        let mut pointer = u64::from(low) | u64::from(high) << 32;
        let Some(offsets) = origin.path.offsets.get(..usize::from(origin.path.depth)) else {
            return Err(Error::Argument.context("native queued pointer path depth"));
        };
        for &offset in offsets {
            let Some(address) = pointer.checked_add_signed(i64::from(offset)) else {
                return Ok(None);
            };
            let value = self.scalar_bytes::<8>(Range { address, size: 8 })?;
            let Some(value) = value else { return Ok(None) };
            pointer = u64::from_le_bytes(value);
        }
        Ok(Some(pointer))
    }

    fn bounds(&mut self, expression: &n::ScalarExpr) -> Result<Option<(u32, u32)>, Error> {
        let identity = expression.runtime_identity();
        if let Some(bounds) = self.ranges.get(&identity) {
            return Ok(*bounds);
        }
        let key = bounds::Key {
            source: self.source.identity(),
            expression: identity,
            groups: self.groups,
            local: self.info.local_size,
        };
        if let Some(fact) = self.bounds.get(&key) {
            let mut unchanged = true;
            for &(bank, byte, previous) in &fact.inputs {
                if self.word(bank, byte)? != previous {
                    unchanged = false;
                    break;
                }
            }
            if unchanged {
                self.ranges.insert(identity, fact.bounds);
                self.bounds.record(true);
                return Ok(fact.bounds);
            }
        }
        let mut failure = None;
        let mut inputs = Vec::new();
        let groups = self.groups.unwrap_or([0; 3]);
        let local = self.info.local_size;
        let mut evaluator =
            std::mem::replace(&mut self.evaluator, n::ScalarEvaluator::new(groups, local));
        let bounds =
            evaluator.evaluate(expression, &mut |bank, byte| match self.word(bank, byte) {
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
        // Deterministic evaluation with unchanged observed inputs follows the
        // same branches. Missing words are dependencies too, not assumed zero.
        inputs.sort_unstable();
        inputs.dedup();
        self.bounds.insert(
            key,
            bounds::Fact {
                _expression: expression.clone(),
                inputs,
                bounds,
            },
        );
        self.bounds.record(false);
        self.ranges.insert(identity, bounds);
        Ok(bounds)
    }

    fn displacement_bounds(
        &mut self,
        displacement: &n::GlobalDisplacement,
    ) -> Result<Option<n::OffsetRange>, Error> {
        let mut failure = None;
        let offsets = displacement.evaluate_with(|expression| match self.bounds(expression) {
            Ok(value) => value,
            Err(error) => {
                failure = Some(error);
                None
            }
        });
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(offsets)
    }

    pub(super) fn check(&mut self, proof: &NativeRootProof, range: Range) -> Result<Proof, Error> {
        let extent = &proof.origin.extent;
        let Some(displacement) = &extent.displacement else {
            return Ok(Proof::UnboundedOffset);
        };
        if extent.bytes == 0 {
            return Ok(Proof::UnboundedOffset);
        }
        match self.pointer(proof)? {
            None => return Ok(Proof::MissingInputs),
            Some(pointer) if pointer != proof.pointer => return Ok(Proof::PointerChanged),
            Some(_) => {}
        }
        let Some(offsets) = self.displacement_bounds(displacement)? else {
            return Ok(Proof::MissingInputs);
        };
        let start = proof.pointer.checked_add_signed(offsets.min);
        let end = proof
            .pointer
            .checked_add_signed(offsets.max)
            .and_then(|last| last.checked_add(u64::from(extent.bytes)));
        let covered = offsets.min <= offsets.max
            && start
                .zip(end)
                .zip(range.address.checked_add(range.size))
                .is_some_and(|((start, end), limit)| start >= range.address && end <= limit);
        if !covered {
            self.bounds.reject(
                self.source.identity(),
                proof,
                range,
                offsets,
                self.groups,
                self.executor.command_cursor,
            );
        }
        Ok(if covered {
            Proof::Covered
        } else {
            Proof::OutsideAllocation
        })
    }
}
