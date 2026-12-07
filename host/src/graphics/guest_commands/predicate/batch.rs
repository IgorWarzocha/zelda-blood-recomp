//! Ordered admission for a multi-operation Program with per-op Condition ranges.
use super::{Condition, Cursor};
use crate::fault::BootFault;
use crate::graphics::{
    fault,
    guest_commands::{
        queue::Queue,
        schedule::{Advance, Block, Gpu, Ready, flush},
    },
    guest_memory::{
        BoundGate, DeviceWords, IssuePlan, IssuePreparation, OrderedPredicate, PredicatePrefix,
    },
};

pub(in crate::graphics::guest_commands) enum BatchStep {
    AdvanceProgram,
    Retry,
    Return(Advance),
    Block(Block),
}

enum BatchGate {
    Ready(BoundGate),
    RunUnconditional(nvn::Program),
    SkipAll,
    Metadata(nvn::PredicateMetadata),
    WaitPreparation(nvn::Program),
    FlushGuardedImport,
    NeedCpu { index: usize, test: Condition },
}

enum PendingReady {
    Unconditional {
        body: nvn::Program,
        tail: Option<u64>,
    },
    WaitPreparation(nvn::Program),
}

struct PendingBatch {
    point: usize,
    program: u64,
    kind: PendingReady,
}

struct CompiledBatch {
    key: (u64, usize, usize),
    unique_addrs: Box<[u64]>,
    gate_to_unique: Box<[u16]>,
}

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct BatchCursor {
    state: Option<(usize, usize, Vec<Option<bool>>)>,
    pending_ready: Option<PendingBatch>,
    compiled_cache: platform::fast_hash::FastHashMap<(u64, usize, usize), CompiledBatch>,
    classified_scratch: Vec<Option<OrderedPredicate>>,
}

impl BatchCursor {
    pub(in crate::graphics::guest_commands) fn drive(
        &mut self,
        predicate: &mut Cursor,
        point: usize,
        ordinal: usize,
        gates: &[(std::ops::Range<usize>, Condition)],
        body: &nvn::Program,
        input_plan: Option<&IssuePlan>,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        native: &mut Ready,
    ) -> Result<BatchStep, BootFault> {
        if let Some(program) =
            predicate.metadata_dependency(queue.identity, point, ordinal, gates[0].1)
        {
            return Ok(BatchStep::Return(Advance::Blocked(Block::Issue(
                "predicate-metadata",
                program,
            ))));
        }
        if !predicate.pending() && !native.prepare(gpu)? {
            flush(queue, gpu, native, "guarded-image-import")?;
            return Ok(BatchStep::Retry);
        }
        if predicate.pending() {
            self.pending_ready = None;
            let (_, active_idx, vals) = self
                .state
                .as_mut()
                .expect("pending batch CPU observation state");
            let idx = *active_idx;
            let test = gates[idx].1;
            return match predicate.observe((point, Some(idx)), test, gpu)? {
                Ok(run) => {
                    vals[idx] = Some(run);
                    Ok(BatchStep::Retry)
                }
                Err(block) => Ok(BatchStep::Block(block)),
            };
        }
        let body_key = body.lifetime_key().0;
        if let Some(pending) = self.pending_ready.take() {
            if pending.point == point && pending.program == body_key {
                match pending.kind {
                    PendingReady::Unconditional {
                        body: pending_body,
                        tail,
                    } => {
                        match pending_body.prepared(Some(&|pso| gpu.demand.pipeline(pso))) {
                            Ok(Some(ready)) => {
                                let current_tail = queue
                                    .tail
                                    .as_ref()
                                    .or(native.last_tail.as_ref())
                                    .map(nvn::Submission::value);
                                if current_tail == tail {
                                    native.note_queue(queue.address);
                                    native.push(ready);
                                    self.state = None;
                                    return Ok(BatchStep::AdvanceProgram);
                                }
                                // Another queue submitted while blocked; re-validate gates once.
                            }
                            Ok(None) => {
                                if !native.is_empty()
                                    && (native.programs.len() >= 256
                                        || (native.programs.len() >= 32
                                            && native.gpu_idle(queue.tail.as_ref())?))
                                {
                                    flush(queue, gpu, native, "recording-pending")?;
                                }
                                let key = pending_body.lifetime_key().0;
                                self.pending_ready = Some(PendingBatch {
                                    point,
                                    program: body_key,
                                    kind: PendingReady::Unconditional {
                                        body: pending_body,
                                        tail,
                                    },
                                });
                                return Ok(BatchStep::Return(Advance::Blocked(Block::Issue(
                                    "retained-recording",
                                    key,
                                ))));
                            }
                            Err(error) => {
                                flush(queue, gpu, native, "recording-error")?;
                                return Err(fault(error));
                            }
                        }
                    }
                    PendingReady::WaitPreparation(pending_body) => {
                        match pending_body.prepared(Some(&|pso| gpu.demand.pipeline(pso))) {
                            Ok(Some(_)) => {
                                // Preparation completed; fall through to admit_batch with fresh state.
                            }
                            Ok(None) => {
                                if !native.is_empty()
                                    && (native.programs.len() >= 256
                                        || (native.programs.len() >= 32
                                            && native.gpu_idle(queue.tail.as_ref())?))
                                {
                                    flush(queue, gpu, native, "recording-pending")?;
                                }
                                let key = pending_body.lifetime_key().0;
                                self.pending_ready = Some(PendingBatch {
                                    point,
                                    program: body_key,
                                    kind: PendingReady::WaitPreparation(pending_body),
                                });
                                return Ok(BatchStep::Return(Advance::Blocked(Block::Issue(
                                    "recording-pending",
                                    key,
                                ))));
                            }
                            Err(error) => return Err(fault(error)),
                        }
                    }
                }
            }
        }
        let cpu_slice = match &self.state {
            Some((pt, _, vals)) if *pt == point => vals.as_slice(),
            _ => &[],
        };
        let cache_key = (body_key, gates.as_ptr() as usize, gates.len());
        if self.compiled_cache.len() >= 1024 && !self.compiled_cache.contains_key(&cache_key) {
            self.compiled_cache.clear();
        }
        let compiled = self.compiled_cache.entry(cache_key).or_insert_with(|| {
            let mut unique_addrs = Vec::new();
            let mut gate_to_unique = Vec::with_capacity(gates.len());
            for (_, test) in gates {
                let addr = test.address();
                let slot = if let Some(pos) = unique_addrs.iter().position(|&a| a == addr) {
                    pos
                } else {
                    let pos = unique_addrs.len();
                    unique_addrs.push(addr);
                    pos
                };
                gate_to_unique.push(slot as u16);
            }
            CompiledBatch {
                key: cache_key,
                unique_addrs: unique_addrs.into_boxed_slice(),
                gate_to_unique: gate_to_unique.into_boxed_slice(),
            }
        });
        debug_assert_eq!(compiled.key, cache_key);
        match admit_batch(
            gpu,
            gates,
            compiled,
            body,
            &mut native.prefix,
            &native.programs,
            queue
                .tail
                .as_ref()
                .or(native.last_tail.as_ref())
                .map(nvn::Submission::value),
            &mut native.preparation,
            input_plan,
            cpu_slice,
            &mut self.classified_scratch,
        )? {
            BatchGate::Ready(bound) => {
                native.note_queue(queue.address);
                native.push_gate(bound, gpu)?;
                self.state = None;
                Ok(BatchStep::AdvanceProgram)
            }
            BatchGate::RunUnconditional(uncond) => {
                let ready = if uncond.has_retained_preparation() {
                    match uncond.prepared(Some(&|pso| gpu.demand.pipeline(pso))) {
                        Ok(Some(ready)) => ready,
                        Ok(None) => {
                            if !native.is_empty()
                                && (native.programs.len() >= 256
                                    || (native.programs.len() >= 32
                                        && native.gpu_idle(queue.tail.as_ref())?))
                            {
                                flush(queue, gpu, native, "recording-pending")?;
                            }
                            let key = uncond.lifetime_key().0;
                            let tail = queue
                                .tail
                                .as_ref()
                                .or(native.last_tail.as_ref())
                                .map(nvn::Submission::value);
                            self.pending_ready = Some(PendingBatch {
                                point,
                                program: body_key,
                                kind: PendingReady::Unconditional { body: uncond, tail },
                            });
                            return Ok(BatchStep::Return(Advance::Blocked(Block::Issue(
                                "retained-recording",
                                key,
                            ))));
                        }
                        Err(error) => {
                            flush(queue, gpu, native, "recording-error")?;
                            return Err(fault(error));
                        }
                    }
                } else {
                    uncond
                };
                native.note_queue(queue.address);
                native.push(ready);
                self.state = None;
                Ok(BatchStep::AdvanceProgram)
            }
            BatchGate::SkipAll => {
                self.state = None;
                Ok(BatchStep::AdvanceProgram)
            }
            BatchGate::Metadata(wait) => {
                let program = wait.identity();
                predicate.wait_for_metadata(wait);
                if !native.is_empty()
                    && (native.programs.len() >= 256
                        || (native.programs.len() >= 32 && native.gpu_idle(queue.tail.as_ref())?))
                {
                    flush(queue, gpu, native, "predicate-metadata")?;
                }
                Ok(BatchStep::Return(Advance::Blocked(Block::Issue(
                    "predicate-metadata",
                    program,
                ))))
            }
            BatchGate::WaitPreparation(wait_body) => {
                if !native.is_empty()
                    && (native.programs.len() >= 256
                        || (native.programs.len() >= 32 && native.gpu_idle(queue.tail.as_ref())?))
                {
                    flush(queue, gpu, native, "recording-pending")?;
                }
                match wait_body.prepared(Some(&|pso| gpu.demand.pipeline(pso))) {
                    Ok(Some(_)) => Ok(BatchStep::Retry),
                    Ok(None) => {
                        let key = wait_body.lifetime_key().0;
                        self.pending_ready = Some(PendingBatch {
                            point,
                            program: body_key,
                            kind: PendingReady::WaitPreparation(wait_body),
                        });
                        Ok(BatchStep::Return(Advance::Blocked(Block::Issue(
                            "recording-pending",
                            key,
                        ))))
                    }
                    Err(error) => Err(fault(error)),
                }
            }
            BatchGate::FlushGuardedImport => {
                flush(queue, gpu, native, "guarded-image-import")?;
                Ok(BatchStep::Retry)
            }
            BatchGate::NeedCpu { index, test } => {
                flush(queue, gpu, native, "render-predicate")?;
                let entry = self
                    .state
                    .get_or_insert_with(|| (point, index, vec![None; gates.len()]));
                if entry.0 != point {
                    *entry = (point, index, vec![None; gates.len()]);
                } else {
                    entry.1 = index;
                }
                match predicate.observe((point, Some(index)), test, gpu)? {
                    Ok(run) => {
                        entry.2[index] = Some(run);
                        Ok(BatchStep::Retry)
                    }
                    Err(block) => Ok(BatchStep::Block(block)),
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn admit_batch(
    gpu: &mut Gpu<'_>,
    gates: &[(std::ops::Range<usize>, Condition)],
    compiled: &CompiledBatch,
    body: &nvn::Program,
    prefix: &mut PredicatePrefix,
    prefix_programs: &[nvn::Program],
    tail: Option<u64>,
    preparation: &mut IssuePreparation,
    input_plan: Option<&IssuePlan>,
    cpu_decisions: &[Option<bool>],
    classified: &mut Vec<Option<OrderedPredicate>>,
) -> Result<BatchGate, BootFault> {
    let _trace = platform::frame_trace::Span::begin(
        "nvn_predicate_admission",
        format_args!("batch_gates={}", gates.len()),
    );
    enum Choice {
        Cpu(bool),
        IntraDevice([nvn::PredicateOperand; 2]),
        Device(DeviceWords, [nvn::PredicateOperand; 2]),
    }
    enum IntraCheck {
        NoWrite,
        Device([nvn::PredicateOperand; 2]),
        NeedCpu,
    }
    let body_has_writers = body.has_predicate_operand_writers();
    classified.clear();
    let unique_addrs: &[u64] = &compiled.unique_addrs;
    if !unique_addrs.is_empty() {
        prefix.classify_batch(
            gpu.resources,
            gpu.space,
            tail,
            prefix_programs,
            unique_addrs,
            classified,
        );
    }
    let mut bound_cache: smallvec::SmallVec<[Option<[nvn::PredicateOperand; 2]>; 32]> =
        smallvec::smallvec![None; unique_addrs.len()];
    let mut intra_cache: smallvec::SmallVec<[Option<IntraCheck>; 32]> = if body_has_writers {
        (0..unique_addrs.len()).map(|_| None).collect()
    } else {
        smallvec::SmallVec::new()
    };
    let mut choices: smallvec::SmallVec<[(usize, std::ops::Range<usize>, Condition, Choice); 64]> =
        smallvec::SmallVec::with_capacity(gates.len());
    for (idx, (range, test)) in gates.iter().enumerate() {
        if let Some(Some(run)) = cpu_decisions.get(idx) {
            choices.push((idx, range.clone(), *test, Choice::Cpu(*run)));
            continue;
        }
        let slot = compiled.gate_to_unique[idx] as usize;
        let ordered = classified[slot];
        let decision = match ordered {
            Some(OrderedPredicate::Cpu([a, b])) => {
                if !body_has_writers {
                    Choice::Cpu((a != b) == test.not_equal)
                } else {
                    if intra_cache[slot].is_none() {
                        let first_span = gpu.device.binding(test.address, 8).ok();
                        let second_span = test
                            .address
                            .checked_add(16)
                            .and_then(|va| gpu.device.binding(va, 8).ok());
                        let intra = first_span.as_ref().is_some_and(|s| {
                            body.writes_predicate_operand(s.address(), s.address() + 8)
                        }) || second_span.as_ref().is_some_and(|s| {
                            body.writes_predicate_operand(s.address(), s.address() + 8)
                        });
                        intra_cache[slot] = Some(if intra {
                            if let Some((s0, s1)) = first_span.zip(second_span) {
                                IntraCheck::Device([
                                    nvn::PredicateOperand::Device(s0),
                                    nvn::PredicateOperand::Device(s1),
                                ])
                            } else {
                                IntraCheck::NeedCpu
                            }
                        } else {
                            IntraCheck::NoWrite
                        });
                    }
                    match intra_cache[slot].as_ref().unwrap() {
                        IntraCheck::NoWrite => Choice::Cpu((a != b) == test.not_equal),
                        IntraCheck::Device(operands) => Choice::IntraDevice(operands.clone()),
                        IntraCheck::NeedCpu => {
                            return Ok(BatchGate::NeedCpu {
                                index: idx,
                                test: *test,
                            });
                        }
                    }
                }
            }
            Some(OrderedPredicate::Device(words)) => {
                let operands = if let Some(cached) = &bound_cache[slot] {
                    cached.clone()
                } else {
                    let Some(bound) = words.bind(gpu.device, test.address) else {
                        return Ok(BatchGate::NeedCpu {
                            index: idx,
                            test: *test,
                        });
                    };
                    bound_cache[slot] = Some(bound.clone());
                    bound
                };
                Choice::Device(words, operands)
            }
            None => {
                return Ok(BatchGate::NeedCpu {
                    index: idx,
                    test: *test,
                });
            }
        };
        choices.push((idx, range.clone(), *test, decision));
    }
    // Retain the original Program and IssuePlan with a compact OpPredicate::Skip
    // mask instead of rebuilding Program + Footprint synchronously on the queue
    // owner. Recording workers skip masked ops directly during encoding.
    let mut skipped_ops = 0usize;
    let mut has_skips = false;
    let mut has_device = false;
    for (_, range, _, choice) in &choices {
        match choice {
            Choice::Cpu(false) => {
                skipped_ops += range.len();
                has_skips = true;
            }
            Choice::Cpu(true) => {}
            Choice::IntraDevice(_) | Choice::Device(..) => has_device = true,
        }
    }
    if skipped_ops == body.native_commands() {
        return Ok(BatchGate::SkipAll);
    }
    if !has_skips && !has_device {
        return Ok(BatchGate::RunUnconditional(body.clone()));
    }
    let fallback_without_skips = |gpu: &mut Gpu<'_>,
                                  skips_opt: Option<&[std::ops::Range<usize>]>|
     -> Result<BatchGate, BootFault> {
        let owned: smallvec::SmallVec<[std::ops::Range<usize>; 32]>;
        let skips: &[std::ops::Range<usize>] = match skips_opt {
            Some(s) => s,
            None => {
                owned = choices
                    .iter()
                    .filter(|(_, _, _, choice)| matches!(choice, Choice::Cpu(false)))
                    .map(|(_, range, _, _)| range.clone())
                    .collect();
                &owned
            }
        };
        let Some(filtered) = body.without_cpu_skips(gpu.device, skips).map_err(fault)? else {
            return Ok(BatchGate::SkipAll);
        };
        gpu.resources
            .derive_cpu_skip_plan(gpu.device, body, input_plan, &filtered, skips)?;
        Ok(BatchGate::RunUnconditional(filtered))
    };
    // Zero-copy CPU-skip fast path: when every gate resolved on CPU (zero GPU
    // device predicates), nothing is optional on the GPU — bypass
    // qualify_gpu_gated_batch, Wanted::select preservation, and select_ready!
    // Poll `prepare_predicate_batch` BEFORE `has_ordered_launches()` so an
    // unsealed background recording waits for its worker seal instead of
    // conservatively falling through to synchronous `without_cpu_skips` +
    // `Source::seal` + `Plan::build` on `nvn-queue-progr`.
    if !has_device && has_skips {
        let skips: smallvec::SmallVec<[std::ops::Range<usize>; 32]> = choices
            .iter()
            .filter(|(_, _, _, choice)| matches!(choice, Choice::Cpu(false)))
            .map(|(_, range, _, _)| range.clone())
            .collect();
        match body.prepare_predicate_batch(gpu.device, &[]) {
            nvn::PredicatePreparation::Ready(source) => {
                if !body.has_ordered_launches()
                    && let Some(reused_plan) = gpu
                        .resources
                        .try_reuse_cpu_skip_plan(gpu.device, body, input_plan, &skips)?
                    && let Ok(draw) = source.select_deferred(&[])
                {
                    let entries: Vec<_> = choices
                        .into_iter()
                        .map(|(_, range, _, choice)| {
                            let op = match choice {
                                Choice::Cpu(true) => nvn::OpPredicate::Run,
                                Choice::Cpu(false) => nvn::OpPredicate::Skip,
                                _ => unreachable!("CPU-only skip fast path"),
                            };
                            (range, op)
                        })
                        .collect();
                    let (masked_body, preludes) = gpu
                        .device
                        .predicate_program_batch(draw, entries, |_| {
                            unreachable!("CPU-only skip fast path has no device predicates")
                        })
                        .map_err(fault)?;
                    debug_assert!(preludes.is_empty());
                    reused_plan.attach(&masked_body);
                    return Ok(BatchGate::RunUnconditional(masked_body));
                }
            }
            nvn::PredicatePreparation::Metadata(wait) => {
                return Ok(BatchGate::Metadata(wait));
            }
            nvn::PredicatePreparation::Declined(
                "draw-pipeline-pending" | "draw-upload-pending",
            ) => {
                return Ok(BatchGate::WaitPreparation(body.clone()));
            }
            nvn::PredicatePreparation::Declined(_) => {}
        }
        return fallback_without_skips(gpu, Some(&skips));
    }
    let operands_written_by_body = |operands: &[nvn::PredicateOperand; 2]| {
        body_has_writers
            && operands.iter().any(|op| {
                matches!(
                    op,
                    nvn::PredicateOperand::Device(slice)
                        if body.writes_predicate_operand(slice.address(), slice.address() + 8)
                )
            })
    };
    let device_ranges: smallvec::SmallVec<[std::ops::Range<usize>; 32]> = choices
        .iter()
        .filter(|(_, _, _, choice)| matches!(choice, Choice::IntraDevice(_) | Choice::Device(..)))
        .map(|(_, range, _, _)| range.clone())
        .collect();
    let source = match body.prepare_predicate_batch(gpu.device, &device_ranges) {
        nvn::PredicatePreparation::Ready(source) => source,
        nvn::PredicatePreparation::Metadata(wait) => return Ok(BatchGate::Metadata(wait)),
        nvn::PredicatePreparation::Declined("draw-pipeline-pending" | "draw-upload-pending") => {
            return Ok(BatchGate::WaitPreparation(body.clone()));
        }
        nvn::PredicatePreparation::Declined("uninitialized-target") => {
            if let Some((index, _, test, _)) = choices.iter().find(|(_, _, _, c)| {
                matches!(c, Choice::Device(_, operands) if !operands_written_by_body(operands))
            }) {
                return Ok(BatchGate::NeedCpu {
                    index: *index,
                    test: *test,
                });
            }
            if !has_device && has_skips {
                return fallback_without_skips(gpu, None);
            }
            return Err(fault((
                "batched conditional draw declined",
                "uninitialized-target",
            )));
        }
        nvn::PredicatePreparation::Declined(reason) => {
            if !has_device && has_skips {
                return fallback_without_skips(gpu, None);
            }
            return Err(fault(("batched conditional draw declined", reason)));
        }
    };
    let candidate = match gpu.resources.qualify_gpu_gated_batch(
        gpu.device,
        gpu.space,
        source,
        preparation,
        input_plan,
    ) {
        Ok(candidate) => candidate,
        Err("guarded-image-import") => return Ok(BatchGate::FlushGuardedImport),
        Err(_) => {
            if let Some((index, _, test, _)) = choices
                .iter()
                .find(|(_, _, _, c)| !matches!(c, Choice::Cpu(_)))
            {
                return Ok(BatchGate::NeedCpu {
                    index: *index,
                    test: *test,
                });
            }
            if has_skips {
                return fallback_without_skips(gpu, None);
            }
            return Ok(BatchGate::RunUnconditional(body.clone()));
        }
    };
    let mut entries = Vec::with_capacity(choices.len());
    let mut residents = Vec::new();
    let mut resident_predicate = gpu.resources.resident_predicates(preparation, &candidate);
    for (_, range, test, choice) in choices {
        let op = match choice {
            Choice::Cpu(true) => nvn::OpPredicate::Run,
            Choice::Cpu(false) => nvn::OpPredicate::Skip,
            Choice::IntraDevice(operands) => nvn::OpPredicate::Device {
                operands,
                not_equal: test.not_equal,
                guest_address: test.address,
                inline: true,
            },
            Choice::Device(words, operands) => {
                let resident = resident_predicate(words);
                let inline = resident.is_some() || operands_written_by_body(&operands);
                if let Some(proof) = resident {
                    residents.push(proof);
                }
                nvn::OpPredicate::Device {
                    operands,
                    not_equal: test.not_equal,
                    guest_address: test.address,
                    inline,
                }
            }
        };
        entries.push((range, op));
    }
    drop(resident_predicate);
    let resources = &*gpu.resources;
    let bound = candidate
        .bind_batch(gpu.device, entries, residents, |addr| {
            resources.predicate_lineage(addr, prefix_programs, tail)
        })
        .map_err(fault)?;
    Ok(BatchGate::Ready(bound))
}
