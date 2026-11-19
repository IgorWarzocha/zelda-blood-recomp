//! Scalar proofs consume immutable queued bytes, never a later CPU arena.
use super::*;
use crate::native::DeviceSession;
use crate::native::asynchronous::NativeRootProof;
use std::collections::{HashMap, HashSet};
mod discovery;
mod enclosure;
mod images;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Proof {
    Covered { address: u64, bytes: u64 },
    MissingInputs,
    PointerChanged,
    UnboundedOffset,
    OutsideAllocation { reachable: Option<(u64, u64)> },
}

pub(super) struct Words<'a> {
    executor: &'a Executor,
    runtime: &'a DeviceSession,
    source: &'a n::Source,
    info: n::ProgramInfo,
    groups: Option<[u32; 3]>,
    banks: &'a mut Banks,
    cached: HashMap<(u8, u32), Option<u32>>,
    // Operation-local attempts, never a coverage or cross-command reuse proof.
    generation_attempts: HashSet<(u64, u64)>,
    bounds: bounds::Bounds,
    evaluator: n::ScalarEvaluator,
    missing: Vec<Range>,
    image_inputs: Option<&'a super::super::images::HandleRead<'a>>,
    image_rejection: Option<crate::native::replay::image_receipt::Reason>,
}

impl<'a> Words<'a> {
    pub(super) fn new(
        executor: &'a Executor,
        runtime: &'a DeviceSession,
        source: &'a n::Source,
        info: n::ProgramInfo,
        banks: &'a mut Banks,
        groups: Option<[u32; 3]>,
        mut bounds: bounds::Bounds,
    ) -> Self {
        bounds.begin(bounds::Key {
            source: source.identity(),
            groups,
            local: info.local_size,
        });
        Self {
            executor,
            runtime,
            source,
            info,
            groups,
            banks,
            cached: HashMap::new(),
            generation_attempts: HashSet::new(),
            bounds,
            evaluator: n::ScalarEvaluator::new(groups.unwrap_or([0; 3]), info.local_size),
            missing: Vec::new(),
            image_inputs: None,
            image_rejection: None,
        }
    }

    pub(super) fn with_program(mut self, program: &n::ScalarProgram) -> Self {
        self.evaluator = program.evaluator(self.groups.unwrap_or([0; 3]), self.info.local_size);
        self
    }

    pub(super) fn into_bounds(mut self) -> bounds::Bounds {
        self.bounds
            .record_program_work(self.evaluator.take_program_work());
        self.bounds
    }

    pub(super) fn take_missing(&mut self) -> Vec<Range> {
        std::mem::take(&mut self.missing)
    }

    fn scalar_bytes<const N: usize>(&mut self, range: Range) -> Result<Option<[u8; N]>, Error> {
        if let Some(inputs) = self.image_inputs
            && let Some(reason) = inputs.rejection(self.executor, self.runtime, range)?
        {
            self.image_rejection.get_or_insert(reason);
            return Ok(None);
        }
        match self.queued_scalar_bytes::<N>(range) {
            Ok(Some(bytes)) => return Ok(Some(bytes)),
            Ok(None) => {}
            Err(error) if unavailable_memory(&error) => {}
            Err(error) => return Err(error),
        }
        let gpu = self.executor.native_pointer_bytes::<N>(
            self.runtime,
            range,
            if self.image_inputs.is_some() {
                PointerReadCaller::ImageHandle
            } else {
                PointerReadCaller::ShaderMemory
            },
        )?;
        if gpu.is_none() {
            self.missing.push(range);
        }
        Ok(gpu)
    }

    fn queued_scalar_bytes<const N: usize>(&self, range: Range) -> Result<Option<[u8; N]>, Error> {
        if N == 0 || range.size != N as u64 {
            return Err(Error::Argument);
        }
        let probe = || self.executor.probe_queued_input_plan(self.runtime, range);
        let missing = match probe() {
            Ok(Some(plan)) => {
                if let Some(bytes) = plan.cpu_bytes::<N>(range.size)? {
                    return Ok(Some(bytes));
                }
                plan.missing_cpu_ranges(range)
            }
            Err(error) if !unavailable_memory(&error) => return Err(error),
            _ => {
                // A mapping may have appeared since the failed observation.
                let Some(plan) = probe()? else {
                    return Ok(None);
                };
                plan.missing_cpu_ranges(range)
            }
        };
        for missing in missing {
            self.runtime.capture_unchanged_queued_target(missing)?;
        }
        // Always rebuild, even without local capture: mapping, queued sources
        // and completion publication can change concurrently. The fresh
        // coverage decision and bytes must come from this same new snapshot.
        let Some(current) = probe()? else {
            return Ok(None);
        };
        if current.gpu_fully_owned() {
            current.cpu_bytes(range.size)
        } else {
            Ok(None)
        }
    }

    pub(super) fn candidate_range(
        &self,
        proof: &NativeRootProof,
        range: Range,
    ) -> Result<Option<Range>, Error> {
        let Ok(Some(pool)) = self.runtime.probe_gpu_pool(range.address) else {
            return Ok(None);
        };
        if pool.serial != proof.pool.serial || pool.generation != proof.pool.generation {
            return Ok(None);
        }
        // Reconcile a retained alternative even when its selecting pointer is
        // GPU-opaque. Discovering only newly resolved pointers misses captured
        // leaves whose CPU slices were invalidated after queue capture.
        let selected = proof
            .origin
            .extent
            .displacement
            .as_ref()
            .filter(|offset| {
                proof.leaf && offset.terms.is_empty() && proof.origin.extent.bytes != 0
            })
            .and_then(|offset| {
                let address = proof.pointer.checked_add_signed(offset.constant)?;
                let size = u64::from(proof.origin.extent.bytes);
                let end = address.checked_add(size)?;
                (address >= range.address && end <= range.address.checked_add(range.size)?)
                    .then_some(Range { address, size })
            })
            .unwrap_or(range);
        // Only the packet's original CPU history and ordered GPU generations
        // may fill this window. No unchanged-current-RAM capture or new stamp.
        self.executor
            .materialize_queued_cpu_generation(self.runtime, selected)
            .map(|available| available.then_some(selected))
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
        // These C0 words are patched from indirect GPU parameters after stage
        // preparation. Their current CPU bank image is not a handle value.
        if self.image_inputs.is_some()
            && bank == 0
            && if self.info.stage == n::Stage::Compute {
                (4..16).contains(&byte)
            } else {
                byte == 0x644 || (0x8e0..0x8ec).contains(&byte) || byte == 0x8f0
            }
        {
            return Ok(None);
        }
        let at = byte as usize;
        let stage = self.info.stage.nvn_index();
        match bank {
            0 if self.info.stage == n::Stage::Compute && (4..16).contains(&byte) => Ok(self
                .groups
                .and_then(|groups| groups.get((at - 4) / 4).copied())),
            0 | 1 => self.banks.word(self.executor, self.source, bank, byte),
            2 if self.info.stage != n::Stage::Compute => {
                self.banks.word(self.executor, self.source, bank, byte)
            }
            17 if stage != 2 => self.banks.word(self.executor, self.source, bank, byte),
            3..=17 => {
                let slot = usize::from(bank) - 3;
                let range = self.executor.active.ubos[stage][slot];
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
        let mut pointer = if self.image_inputs.is_none() && local::owned(self.info, origin.bank) {
            let Some(pointer) = local::pointer(
                self.executor,
                self.source,
                self.info,
                self.banks,
                self.groups,
                origin.bank,
                origin.byte,
            )?
            else {
                return Ok(None);
            };
            pointer
        } else {
            let Some(high_byte) = origin.byte.checked_add(4) else {
                return Ok(None);
            };
            let (Some(low), Some(high)) = (
                self.word(origin.bank, origin.byte)?,
                self.word(origin.bank, high_byte)?,
            ) else {
                return Ok(None);
            };
            u64::from(low) | u64::from(high) << 32
        };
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

    fn retained_bounds(
        &mut self,
        expression: &n::ScalarExpr,
        kind: bounds::Kind,
    ) -> Result<Option<Option<(u32, u32)>>, Error> {
        let identity = expression.runtime_identity();
        match self.bounds.get(identity, kind) {
            Some(bounds::Observation::Current(value)) => return Ok(Some(value)),
            Some(bounds::Observation::Retained(fact)) => {
                let mut unchanged = true;
                for &(bank, byte, previous) in &fact.inputs {
                    if self.word(bank, byte)? != previous {
                        unchanged = false;
                        break;
                    }
                }
                if unchanged {
                    self.bounds.checked(identity);
                    self.bounds.record(true);
                    return Ok(Some(fact.bounds));
                }
            }
            None => {}
        }
        Ok(None)
    }

    fn bounds(&mut self, expression: &n::ScalarExpr) -> Result<Option<(u32, u32)>, Error> {
        self.evaluate_bounds(expression, bounds::Kind::Exact)
    }

    fn evaluate_bounds(
        &mut self,
        expression: &n::ScalarExpr,
        kind: bounds::Kind,
    ) -> Result<Option<(u32, u32)>, Error> {
        if let Some(bounds) = self.retained_bounds(expression, kind)? {
            return Ok(bounds);
        }
        let identity = expression.runtime_identity();
        let mut failure = None;
        let mut inputs = Vec::new();
        let groups = self.groups.unwrap_or([0; 3]);
        let local = self.info.local_size;
        let mut evaluator =
            std::mem::replace(&mut self.evaluator, n::ScalarEvaluator::new(groups, local));
        let mut read = |bank, byte| match self.word(bank, byte) {
            Ok(value) => {
                inputs.push((bank, byte, value));
                value
            }
            Err(error) => {
                failure = Some(error);
                None
            }
        };
        let bounds = match kind {
            bounds::Kind::Exact => evaluator.evaluate(expression, &mut read),
            bounds::Kind::Enclosure => evaluator.enclosing(expression, &mut read),
        };
        self.bounds.record_domain_work(evaluator.take_domain_work());
        self.evaluator = evaluator;
        if let Some(error) = failure {
            return Err(error);
        }
        // Deterministic evaluation with unchanged observed inputs follows the
        // same branches. Missing words are dependencies too, not assumed zero.
        inputs.sort_unstable();
        inputs.dedup();
        // A total enclosure is reusable with the same observed inputs, but
        // cannot serve exact bounds or select an image handle. A failed loose
        // attempt keeps the ordinary exact fallback and needs no cache entry.
        if kind == bounds::Kind::Exact || bounds.is_some() {
            self.bounds.insert(
                identity,
                kind,
                bounds::Fact {
                    _expression: expression.clone(),
                    inputs,
                    bounds,
                },
            );
        }
        self.bounds.record(false);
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

    pub(super) fn check_extent(
        &mut self,
        proof: &NativeRootProof,
        range: Range,
        pointer: Option<u64>,
    ) -> Result<Proof, Error> {
        let extent = &proof.origin.extent;
        let Some(displacement) = &extent.displacement else {
            return Ok(Proof::UnboundedOffset);
        };
        if extent.bytes == 0 {
            return Ok(Proof::UnboundedOffset);
        }
        // The caller just observed this pointer, then performed only local
        // hint/receipt bookkeeping. Consume that exact observation before
        // offset evaluation; do not repeat nested scalar discovery here.
        match pointer {
            None => return Ok(Proof::MissingInputs),
            Some(pointer) if pointer != proof.pointer => return Ok(Proof::PointerChanged),
            Some(_) => {}
        }
        if let Some(covered) = self.enclosed_extent(proof, range)? {
            return Ok(Proof::Covered {
                address: covered.address,
                bytes: covered.size,
            });
        }
        let Some(offsets) = self.displacement_bounds(displacement)? else {
            return Ok(Proof::MissingInputs);
        };
        if let Some(covered) = window::covered(proof.pointer, extent.bytes, range, offsets) {
            return Ok(Proof::Covered {
                address: covered.address,
                bytes: covered.size,
            });
        }
        self.bounds.reject(
            self.source.identity(),
            proof,
            range,
            offsets,
            self.groups,
            self.executor.command_cursor,
        );
        Ok(Proof::OutsideAllocation {
            reachable: window::possible(proof.pointer, extent.bytes, offsets)
                .map(|range| (range.address, range.size)),
        })
    }
}
