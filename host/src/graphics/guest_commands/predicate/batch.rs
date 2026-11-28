//! Ordered admission for a multi-operation Program with per-op Condition ranges.
use super::{Condition, Cursor};
use crate::fault::BootFault;
use crate::graphics::{
    fault,
    guest_commands::{
        queue::Queue,
        schedule::{Advance, Block, Gpu, Ready, flush},
    },
    guest_memory::{BoundGate, DeviceWords, IssuePlan, IssuePreparation, OrderedPredicate, PredicatePrefix},
};

pub(in crate::graphics::guest_commands) enum BatchStep {
    AdvanceProgram,
    Retry,
    Return(Advance),
    Block(Block),
}

enum BatchGate {
    Ready(BoundGate),
    RunUnconditional,
    SkipAll,
    Metadata(nvn::PredicateMetadata),
    WaitPreparation,
    FlushGuardedImport,
    NeedCpu { index: usize, test: Condition },
}

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct BatchCursor {
    state: Option<(usize, usize, Vec<Option<bool>>)>,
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
            debug_assert!(native.is_empty());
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
            let (_, active_idx, vals) = self
                .state
                .as_mut()
                .expect("pending batch CPU observation state");
            let idx = *active_idx;
            let test = gates[idx].1;
            return match predicate.observe(point * 64 + idx, test, gpu)? {
                Ok(run) => {
                    vals[idx] = Some(run);
                    Ok(BatchStep::Retry)
                }
                Err(block) => Ok(BatchStep::Block(block)),
            };
        }
        let cpu_slice = match &self.state {
            Some((pt, _, vals)) if *pt == point => vals.as_slice(),
            _ => &[],
        };
        match admit_batch(
            gpu,
            gates,
            body,
            &mut native.prefix,
            &native.programs,
            queue.tail.as_ref().map(nvn::Submission::value),
            &mut native.preparation,
            input_plan,
            cpu_slice,
        )? {
            BatchGate::Ready(bound) => {
                native.push_gate(bound, gpu)?;
                self.state = None;
                Ok(BatchStep::AdvanceProgram)
            }
            BatchGate::RunUnconditional => {
                native.push(body.clone());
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
                flush(queue, gpu, native, "predicate-metadata")?;
                Ok(BatchStep::Return(Advance::Blocked(Block::Issue(
                    "predicate-metadata",
                    program,
                ))))
            }
            BatchGate::WaitPreparation => {
                flush(queue, gpu, native, "recording-pending")?;
                match body.prepared(Some(&|pso| gpu.demand.pipeline(pso))) {
                    Ok(Some(_)) => Ok(BatchStep::Retry),
                    Ok(None) => Ok(BatchStep::Return(Advance::Blocked(Block::Issue(
                        "recording-pending",
                        body.lifetime_key().0,
                    )))),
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
                match predicate.observe(point * 64 + index, test, gpu)? {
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

fn admit_batch(
    gpu: &mut Gpu<'_>,
    gates: &[(std::ops::Range<usize>, Condition)],
    body: &nvn::Program,
    prefix: &mut PredicatePrefix,
    prefix_programs: &[nvn::Program],
    tail: Option<u64>,
    preparation: &mut IssuePreparation,
    input_plan: Option<&IssuePlan>,
    cpu_decisions: &[Option<bool>],
) -> Result<BatchGate, BootFault> {
    let _trace = platform::frame_trace::Span::begin(
        "nvn_predicate_admission",
        format_args!("batch_gates={}", gates.len()),
    );
    let ranges: Vec<std::ops::Range<usize>> = gates.iter().map(|(r, _)| r.clone()).collect();
    let source = match body.prepare_predicate_batch(gpu.device, &ranges) {
        nvn::PredicatePreparation::Ready(source) => source,
        nvn::PredicatePreparation::Metadata(wait) => return Ok(BatchGate::Metadata(wait)),
        nvn::PredicatePreparation::Declined("draw-pipeline-pending" | "draw-upload-pending") => {
            return Ok(BatchGate::WaitPreparation);
        }
        nvn::PredicatePreparation::Declined(reason) => {
            return Err(fault(("batched conditional draw declined", reason)));
        }
    };
    enum Choice {
        Cpu(bool),
        IntraDevice([nvn::PredicateOperand; 2]),
        Device(DeviceWords, [nvn::PredicateOperand; 2]),
    }
    let mut choices = Vec::with_capacity(gates.len());
    for (idx, (_, test)) in gates.iter().enumerate() {
        if let Some(Some(run)) = cpu_decisions.get(idx) {
            choices.push(Choice::Cpu(*run));
            continue;
        }
        match prefix.classify(
            gpu.resources,
            gpu.space,
            test.address(),
            tail,
            prefix_programs,
        ) {
            Some(OrderedPredicate::Cpu([a, b])) => {
                let first_span = gpu.device.binding(test.address, 8).ok();
                let second_span = test
                    .address
                    .checked_add(16)
                    .and_then(|va| gpu.device.binding(va, 8).ok());
                let intra = first_span.as_ref().is_some_and(|s| {
                    source.program().writes_raw(s.address(), s.address() + 8)
                }) || second_span.as_ref().is_some_and(|s| {
                    source.program().writes_raw(s.address(), s.address() + 8)
                });
                if intra {
                    let Some((s0, s1)) = first_span.zip(second_span) else {
                        return Ok(BatchGate::NeedCpu {
                            index: idx,
                            test: *test,
                        });
                    };
                    choices.push(Choice::IntraDevice([
                        nvn::PredicateOperand::Device(s0),
                        nvn::PredicateOperand::Device(s1),
                    ]));
                } else {
                    choices.push(Choice::Cpu(test.compare(a, b)));
                }
            }
            Some(OrderedPredicate::Device(words)) => {
                let Some(operands) = words.bind(gpu.device, test.address) else {
                    return Ok(BatchGate::NeedCpu {
                        index: idx,
                        test: *test,
                    });
                };
                choices.push(Choice::Device(words, operands));
            }
            None => {
                return Ok(BatchGate::NeedCpu {
                    index: idx,
                    test: *test,
                });
            }
        }
    }
    let candidate = match gpu.resources.qualify_gpu_gated_batch(
        gpu.device,
        gpu.space,
        source,
        preparation,
        input_plan,
    ) {
        Ok(candidate) => candidate,
        Err("guarded-image-import") => return Ok(BatchGate::FlushGuardedImport),
        Err(reason) => {
            if let Some(idx) = choices.iter().position(|c| !matches!(c, Choice::Cpu(_))) {
                return Ok(BatchGate::NeedCpu {
                    index: idx,
                    test: gates[idx].1,
                });
            }
            if choices.iter().all(|c| matches!(c, Choice::Cpu(true))) {
                return Ok(BatchGate::RunUnconditional);
            }
            let gated_ops: usize = gates.iter().map(|(r, _)| r.len()).sum();
            if gated_ops == body.native_commands()
                && choices.iter().all(|c| matches!(c, Choice::Cpu(false)))
            {
                return Ok(BatchGate::SkipAll);
            }
            return Err(fault(("batched conditional qualification failed", reason)));
        }
    };
    let mut entries = Vec::with_capacity(gates.len());
    let mut residents = Vec::new();
    for ((range, test), choice) in gates.iter().zip(choices) {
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
                let resident = gpu
                    .resources
                    .resident_predicate(words, preparation, &candidate);
                let inline = resident.is_some();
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
        entries.push((range.clone(), op));
    }
    let resources = &*gpu.resources;
    let bound = candidate
        .bind_batch(gpu.device, entries, residents, |addr| {
            resources.predicate_lineage(addr, prefix_programs, tail)
        })
        .map_err(fault)?;
    Ok(BatchGate::Ready(bound))
}
