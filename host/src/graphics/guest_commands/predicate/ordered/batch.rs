//! Issue original setter positions with the draws and reports around them.
//! A decline switches once to the original cuts; it cannot replay a setter.
use super::*;
use crate::graphics::{guest_commands::schedule::Advance, guest_memory::PredicateWriters};

type Gate = (Range<usize>, Condition);
type Setter = (usize, Condition);

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct BatchCursor {
    fallback: Option<Fallback>,
}

#[derive(Default)]
struct Fallback {
    next: usize,
    at: usize,
    segment: Option<Result<nvn::Program, nvn::Error>>,
    resolved: bool,
}

pub(in crate::graphics::guest_commands) struct Batch<'a> {
    pub program: &'a nvn::Program,
    pub gates: &'a [Gate],
    pub setters: &'a [Setter],
    pub input_plan: Option<&'a IssuePlan>,
}

impl BatchCursor {
    pub(in crate::graphics::guest_commands) fn drive(
        &mut self,
        predicate: &mut Cursor,
        point: usize,
        batch: Batch<'_>,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        native: &mut Ready,
    ) -> Result<Option<Advance>, BootFault> {
        if self.fallback.is_none() && !batch.setters.is_empty() {
            match batch.try_group(point, queue, gpu, native)? {
                Ok(()) => return Ok(None),
                Err(reason) => decline(queue.identity, reason),
            }
        }
        let state = self.fallback.get_or_insert_with(Fallback::default);
        let advance = state.drive(predicate, point, &batch, queue, gpu, native)?;
        if advance.is_none() {
            self.fallback = None;
        }
        Ok(advance)
    }
}

enum Operands {
    Host(bool),
    Device([nvn::PredicateOperand; 2]),
}

impl Batch<'_> {
    fn try_group(
        &self,
        point: usize,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        native: &mut Ready,
    ) -> Result<Result<(), &'static str>, BootFault> {
        if native.full() {
            flush(queue, gpu, native, "ready-limit")?;
        }
        if !native.prepare(gpu)? {
            return Ok(Err("setter-group-prior-import"));
        }
        let ranges: Vec<_> = self.gates.iter().map(|(range, _)| range.clone()).collect();
        let nvn::PredicatePreparation::Ready(ready) =
            self.program.prepare_predicate_batch(gpu.device, &ranges)
        else {
            return Ok(Err("setter-group-preparation"));
        };
        let mut writers = PredicateWriters::default();
        writers.extend(gpu.resources, std::slice::from_ref(ready.program()));
        let tail = queue.tail.as_ref().map(nvn::Submission::value);
        let mut planned = Vec::with_capacity(self.setters.len());
        for &(at, test) in self.setters {
            let choice = match native.prefix.classify_with_body(
                gpu.resources,
                gpu.space,
                test.address,
                tail,
                &native.programs,
                Some(&writers),
            ) {
                Some(OrderedPredicate::Cpu([a, b])) => Operands::Host(test.compare(a, b)),
                Some(OrderedPredicate::Device(words)) => {
                    let Some(operands) = words.bind(gpu.device, test.address) else {
                        return Ok(Err("setter-group-mapping"));
                    };
                    Operands::Device(operands)
                }
                None => return Ok(Err("setter-group-operand-authority")),
            };
            planned.push((at, test, choice));
        }

        let mut installed = queue.condition.as_ref();
        let mut replacements = Vec::with_capacity(planned.len());
        let mut comparisons = Vec::new();
        for (at, test, choice) in planned {
            let verdict = match choice {
                Operands::Host(run) => Verdict::Host(run),
                Operands::Device(words) => {
                    let Ok(compare) = gpu.device.predicate_compare(words, test.not_equal) else {
                        return Ok(Err("setter-group-compare"));
                    };
                    let verdict = Verdict::Device(compare.verdict());
                    comparisons.push((at, compare));
                    verdict
                }
            };
            let next = Installed::next(installed, test, verdict)?;
            replacements.push((at, next));
            installed = replacements.last().map(|(_, owner)| owner);
        }

        let mut installed = queue.condition.as_ref();
        let mut setters = replacements.iter().peekable();
        let mut device_gates = Vec::new();
        let mut uses = Vec::new();
        let mut skips = Vec::new();
        let mut inserted = 0;
        let mut removed = 0;
        for (range, test) in self.gates {
            while let Some((_, next)) = setters.next_if(|(at, _)| *at <= range.start) {
                installed = Some(next);
                inserted += usize::from(matches!(next.verdict, Verdict::Device(_)));
            }
            let Some(owner) = installed.filter(|owner| owner.test == *test) else {
                return Ok(Err("setter-group-no-matching-verdict"));
            };
            match &owner.verdict {
                Verdict::Host(true) => {}
                Verdict::Host(false) => {
                    removed += range.len();
                    skips.push(range.clone());
                }
                Verdict::Device(verdict) => {
                    let rebased =
                        (range.start + inserted - removed)..(range.end + inserted - removed);
                    device_gates.push((rebased, verdict.clone()));
                    uses.push(owner.occurrence);
                }
            }
        }

        let Ok(live) = ready
            .program()
            .with_predicate_setters(gpu.device, &skips, comparisons)
        else {
            return Ok(Err("setter-group-projection"));
        };
        if let Some(program) = live {
            let ranges: Vec<_> = device_gates
                .iter()
                .map(|(range, _)| range.clone())
                .collect();
            let nvn::PredicatePreparation::Ready(source) =
                program.prepare_predicate_batch(gpu.device, &ranges)
            else {
                return Ok(Err("setter-group-projected-preparation"));
            };
            let candidate = match gpu.resources.qualify_gpu_setter_group(
                gpu.device,
                gpu.space,
                source,
                &mut native.preparation,
            ) {
                Ok(candidate) => candidate,
                Err(reason) => return Ok(Err(reason)),
            };
            let bound = candidate.bind_verdicts(device_gates).map_err(fault)?;
            native.push_gate(bound, gpu)?;
        }
        for (_, setter) in &replacements {
            setter.trace(queue.identity, point);
        }
        for occurrence in uses {
            retained_gate(queue.identity, occurrence);
        }
        platform::frame_trace::event(
            "nvn_predicate_device",
            format_args!(
                "phase=setter-group queue={} setters={} gates={} original_ops={}",
                queue.identity,
                self.setters.len(),
                self.gates.len(),
                self.program.native_commands()
            ),
        );
        if let Some((_, last)) = replacements.pop() {
            queue.condition = Some(last);
        }
        Ok(Ok(()))
    }
}

impl Fallback {
    fn drive(
        &mut self,
        predicate: &mut Cursor,
        point: usize,
        batch: &Batch<'_>,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        native: &mut Ready,
    ) -> Result<Option<Advance>, BootFault> {
        loop {
            let end = batch
                .setters
                .get(self.next)
                .map_or(batch.program.native_commands(), |&(at, _)| at);
            if self.at < end {
                if native.full() {
                    flush(queue, gpu, native, "ready-limit")?;
                    return Ok(Some(Advance::Runnable));
                }
                if let Some(advance) =
                    self.issue_segment(predicate, batch, end, queue, gpu, native)?
                {
                    return Ok(Some(advance));
                }
                self.at = end;
                self.segment = None;
                self.resolved = false;
                if gpu.completed_cut(native) {
                    return Ok(Some(Advance::Runnable));
                }
            }
            let Some(&(_, test)) = batch.setters.get(self.next) else {
                return Ok(None);
            };
            if let Some(block) = predicate.install(point, test, queue, gpu, native)? {
                return Ok(Some(Advance::Blocked(block)));
            }
            self.next += 1;
        }
    }

    fn issue_segment(
        &mut self,
        predicate: &mut Cursor,
        batch: &Batch<'_>,
        end: usize,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        native: &mut Ready,
    ) -> Result<Option<Advance>, BootFault> {
        let gates = &batch.gates[batch
            .gates
            .partition_point(|(range, _)| range.end <= self.at)..];
        let gates = &gates[..gates.partition_point(|(range, _)| range.start < end)];
        let segment = self.segment.get_or_insert_with(|| {
            if batch.setters.is_empty() {
                Ok(batch.program.clone())
            } else {
                batch
                    .program
                    .predicate_segment(gpu.device, self.at..end, &[])
                    .and_then(|p| p.ok_or(nvn::Error::Invalid("empty original predicate segment")))
            }
        });
        if !self.resolved
            && let Some((_, test)) = gates.first()
        {
            let ranges: Vec<_> = gates
                .iter()
                .map(|(range, _)| range.start - self.at..range.end - self.at)
                .collect();
            let body = segment.as_ref().ok().map(|program| Body {
                program,
                ranges: Some(&ranges),
                input_plan: batch.input_plan,
            });
            let run = loop {
                match predicate.decide(*test, body, queue, gpu, native)? {
                    Decision::Gated => return Ok(None),
                    Decision::Retry => {}
                    Decision::Blocked(block) => return Ok(Some(Advance::Blocked(block))),
                    Decision::Host(run) => break run,
                }
            };
            if !run {
                let skips: Vec<_> = gates.iter().map(|(range, _)| range.clone()).collect();
                let projected = if batch.setters.is_empty() {
                    batch.program.without_cpu_skips(gpu.device, &skips)
                } else {
                    batch
                        .program
                        .predicate_segment(gpu.device, self.at..end, &skips)
                };
                *segment = match projected {
                    Ok(Some(live)) => Ok(live),
                    Ok(None) => return Ok(None),
                    Err(error) => Err(error),
                };
            }
            self.resolved = true;
        }
        let program = segment.as_ref();
        match program
            .map_err(Clone::clone)
            .and_then(|p| p.prepared(Some(&|pso| gpu.demand.pipeline(pso))))
        {
            Ok(Some(ready)) => {
                native.push(ready);
                Ok(None)
            }
            Ok(None) => {
                let original = program.unwrap();
                flush(queue, gpu, native, "recording-pending")?;
                Ok(Some(Advance::Blocked(Block::Issue(
                    "recording-pending",
                    original.lifetime_key().0,
                ))))
            }
            Err(error) => {
                flush(queue, gpu, native, "recording-error")?;
                Err(fault(error))
            }
        }
    }
}
