//! The ordered linker publishes fully qualified groups to recorders, then
//! consumes their products in physical issue order.
use super::{Device, Error, Fragment, Program};
use crate::{CommandCapacity, PreparedMetadata, RecordingPool, program::Compiled};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

const ENCODING_EVENT: &str = "nvn_ordered_encoding";
static NEXT_TRACE_CUT: AtomicU64 = AtomicU64::new(1);

struct Trace {
    cut: u64,
    ordinal: usize,
    operations: usize,
    fragments: usize,
    inline: Option<Inline>,
    terminal: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Inline {
    FullWindow,
    NoPool,
    OrderedState,
}

impl Inline {
    fn label(self) -> &'static str {
        match self {
            Self::FullWindow => "inline_full_window",
            Self::NoPool => "inline_no_pool",
            Self::OrderedState => "inline_ordered_state",
        }
    }
}

pub(super) struct Group {
    pub(super) first: Fragment,
    pub(super) tail: Box<[Fragment]>,
}

impl Group {
    pub(super) fn can_record_independently(&self) -> bool {
        self.first.source.can_record_independently()
            && self
                .tail
                .iter()
                .all(|f| f.source.can_record_independently())
    }

    fn operations(&self) -> usize {
        self.first.op_count() + self.tail.iter().map(Fragment::op_count).sum::<usize>()
    }

    fn owned_input_bytes(&self) -> usize {
        // Shared source/resource allocations are not additional job-local storage.
        std::mem::size_of::<Group>()
            + std::mem::size_of_val(&*self.tail)
            + self.first.owned_encoding_input_bytes()
            + self
                .tail
                .iter()
                .map(Fragment::owned_encoding_input_bytes)
                .sum::<usize>()
    }

    fn record(self, device: &Device, trace: Option<Trace>) -> (Result<Program, Error>, u64) {
        encode(self, trace, |group| {
            Compiled::build_streams(
                device.context(),
                group.first,
                group.tail,
                device.maps.revision(),
                device.timestamps.as_ref().map(|clock| &clock.engine),
                Some(&device.native_tapes),
            )
        })
    }
}

fn encode(
    group: Group,
    trace: Option<Trace>,
    record: impl FnOnce(Group) -> Result<Program, Error>,
) -> (Result<Program, Error>, u64) {
    let begin = platform::frame_trace::configured().then(platform::frame_trace::now_ns);
    let begin_cpu = trace
        .as_ref()
        .and_then(|_| platform::frame_trace::thread_cpu_ns());
    let result = record(group);
    let ns = begin.map_or(0, |begin| {
        platform::frame_trace::now_ns().saturating_sub(begin)
    });
    if let (Some(trace), Some(begin)) = (trace, begin) {
        let cpu = begin_cpu
            .zip(platform::frame_trace::thread_cpu_ns())
            .map(|(before, after)| after.saturating_sub(before));
        platform::frame_trace::event(
            ENCODING_EVENT,
            format_args!(
                "cut={} ordinal={} operations={} fragments={} inline_offer={} terminal={} route={} begin_ns={begin} end_ns={} cpu_ns={} cpu_available={} ok={}",
                trace.cut,
                trace.ordinal,
                trace.operations,
                trace.fragments,
                trace.inline.is_some(),
                trace.terminal,
                trace.inline.map_or("offered", Inline::label),
                begin + ns,
                cpu.unwrap_or(0),
                cpu.is_some(),
                result.is_ok(),
            ),
        );
    }
    (result, ns)
}

type Encoding = PreparedMetadata<(Result<Program, Error>, u64)>;
type Publication = Option<(Program, super::super::ordered::Key)>;

enum Output {
    Ready(Program),
    Encoding {
        job: Encoding,
        publication: Publication,
        input_bytes: usize,
        trace_terminal: bool,
    },
}

fn publish(publication: Publication, program: &Program) -> Result<(), Error> {
    if let Some((source, key)) = publication
        && program.0.encoding()?.generated_use().is_none()
        && let crate::program::Product::Linking(Some(cache)) = &source.0.product
    {
        cache.insert(key, program)?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Work {
    pub(super) submitted: usize,
    // Offered group counts, not installed cache products or executed commands.
    pub(super) singleton_cache_jobs: usize,
    pub(super) oversize_jobs: usize,
    pub(super) inline_jobs: usize,
    pub(super) first_offer_ns: u64,
    pub(super) finish_start_ns: u64,
    pub(super) trace_cut: u64,
    // Set only after this seal's recording and its ordered publication succeed.
    pub(super) terminal_recorded: Option<&'static str>,
    pub(super) claimed: usize,
    pub(super) service_ns: u64,
    pub(super) join_ns: u64,
    pub(super) full: usize,
    pub(super) full_claims: usize,
    pub(super) full_claim_ns: u64,
    pub(super) full_join_ns: u64,
    pub(super) peak_jobs: usize,
    pub(super) peak_input_bytes: usize,
}

#[derive(Default)]
pub(super) struct Ordered {
    pub(super) programs: Vec<Program>,
    pub(super) work: Work,
    pending: VecDeque<Output>,
    outstanding: usize,
    outstanding_input_bytes: usize,
    failure: Option<Error>,
}

impl Ordered {
    fn encoding_trace(
        &mut self,
        group: &Group,
        operations: Option<usize>,
        inline: Option<Inline>,
        terminal: bool,
    ) -> Option<Trace> {
        if !platform::frame_trace::event_enabled(ENCODING_EVENT) {
            return None;
        }
        if self.work.trace_cut == 0 {
            self.work.trace_cut = NEXT_TRACE_CUT.fetch_add(1, Ordering::Relaxed);
        }
        Some(Trace {
            cut: self.work.trace_cut,
            ordinal: self.work.submitted + self.work.inline_jobs,
            operations: operations.unwrap_or_else(|| group.operations()),
            fragments: 1 + group.tail.len(),
            inline,
            terminal,
        })
    }

    pub(super) fn len(&self) -> usize {
        self.programs.len() + self.pending.len()
    }

    pub(super) fn recorded_prefix_ready(&self) -> bool {
        self.failure.is_none()
            && self.len() != 0
            && self.pending.iter().all(|slot| match slot {
                Output::Ready(_) => true,
                Output::Encoding { job, .. } => job.ready_with(|(result, _)| result.is_ok()),
            })
    }

    pub(super) fn offer(
        &mut self,
        device: &Device,
        pool: &RecordingPool,
        group: Group,
        publication: Publication,
        required: bool,
    ) -> Result<(), Error> {
        self.drain_ready()?;
        let capacity = CommandCapacity::current();
        if self.outstanding >= capacity.ordered_recordings {
            if required {
                // A full window already has work. Encode its independent tail
                // here while the older workers run, as on a poolless cut.
                let program =
                    self.record_inline(device, group, Inline::FullWindow, publication, true)?;
                self.lend(program);
                return Ok(());
            }
            if platform::frame_trace::configured() {
                self.work.full += 1;
            }
            self.next(true)?;
            self.drain_ready()?;
        }
        let traced = platform::frame_trace::configured();
        let (trace, input_bytes) = if traced {
            let operations = group.operations();
            self.work.singleton_cache_jobs += usize::from(publication.is_some());
            self.work.oversize_jobs += usize::from(operations > capacity.group_operations);
            let input_bytes = group.owned_input_bytes()
                + publication.as_ref().map_or(0, |(_, key)| key.owned_bytes());
            let trace = self.encoding_trace(&group, Some(operations), None, required);
            (trace, input_bytes)
        } else {
            (None, 0)
        };
        let count = 1 + group.tail.len();
        let context = device.context().clone();
        let clock = device.timestamps.as_ref().map(|clock| clock.engine.clone());
        let tapes = device.native_tapes.clone();
        let revision = device.maps.revision();
        if traced && self.work.submitted == 0 {
            self.work.first_offer_ns = platform::frame_trace::now_ns();
        }
        let job = pool.prepare_claimable("ordered_encoding", count, required, move || {
            encode(group, trace, |group| {
                Compiled::build_streams(
                    &context,
                    group.first,
                    group.tail,
                    revision,
                    clock.as_ref(),
                    Some(&tapes),
                )
            })
        });
        self.pending.push_back(Output::Encoding {
            job,
            publication,
            input_bytes,
            trace_terminal: traced && required,
        });
        self.outstanding += 1;
        if traced {
            self.outstanding_input_bytes += input_bytes;
            self.work.peak_jobs = self.work.peak_jobs.max(self.outstanding);
            self.work.peak_input_bytes =
                self.work.peak_input_bytes.max(self.outstanding_input_bytes);
            self.work.submitted += 1;
        }
        Ok(())
    }

    pub(super) fn begin_finish(&mut self) {
        if self.work.submitted != 0 && platform::frame_trace::configured() {
            self.work.finish_start_ns = platform::frame_trace::now_ns();
        }
    }

    pub(super) fn record_inline(
        &mut self,
        device: &Device,
        group: Group,
        reason: Inline,
        publication: Publication,
        terminal: bool,
    ) -> Result<Program, Error> {
        if matches!(reason, Inline::OrderedState) {
            // Scene/window recording still consumes its ordered host state.
            self.drain()?;
        }
        let trace = self.encoding_trace(&group, None, Some(reason), terminal);
        let (product, ns) = group.record(device, trace);
        if platform::frame_trace::configured() {
            self.work.inline_jobs += 1;
            self.work.service_ns += ns;
        }
        // Issue can encode the independent tail while workers finish earlier
        // groups, but an earlier failure still wins.
        self.drain()?;
        let program = product?;
        publish(publication, &program)?;
        if terminal && platform::frame_trace::configured() {
            self.work.terminal_recorded = Some(reason.label());
        }
        Ok(program)
    }

    pub(super) fn lend(&mut self, program: Program) {
        if self.pending.is_empty() {
            self.programs.push(program);
        } else {
            self.pending.push_back(Output::Ready(program));
        }
    }

    pub(super) fn drain(&mut self) -> Result<(), Error> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        while !self.pending.is_empty() {
            self.next(false)?;
        }
        Ok(())
    }

    fn drain_ready(&mut self) -> Result<(), Error> {
        while self.pending.front().is_some_and(|slot| match slot {
            Output::Ready(_) => true,
            Output::Encoding { job, .. } => job.ready(),
        }) {
            self.next(false)?;
        }
        Ok(())
    }

    fn next(&mut self, full: bool) -> Result<(), Error> {
        let program = match self.take_next(full) {
            Ok(program) => program,
            Err(error) => {
                self.failure = Some(error.clone());
                return Err(error);
            }
        };
        self.programs.push(program);
        Ok(())
    }

    fn take_next(&mut self, full: bool) -> Result<Program, Error> {
        let program = match self.pending.pop_front().unwrap() {
            Output::Ready(program) => program,
            Output::Encoding {
                job,
                publication,
                input_bytes,
                trace_terminal,
            } => {
                self.outstanding -= 1;
                let traced = platform::frame_trace::configured();
                let begin = (traced && !job.ready()).then(platform::frame_trace::now_ns);
                let (result, claimed) = job.finish_claimed();
                if traced {
                    self.outstanding_input_bytes -= input_bytes;
                    self.work.claimed += usize::from(claimed);
                    self.work.full_claims += usize::from(full && claimed);
                }
                if !claimed && let Some(begin) = begin {
                    let elapsed = platform::frame_trace::now_ns().saturating_sub(begin);
                    self.work.join_ns += elapsed;
                    if full {
                        self.work.full_join_ns += elapsed;
                    }
                }
                let (program, ns) = result?;
                if traced {
                    self.work.service_ns += ns;
                    if full && claimed {
                        self.work.full_claim_ns += ns;
                    }
                }
                let program = program?;
                // Recording owns immutable inputs only. Cache mutation and its
                // possible failure stay at this occurrence's ordered result.
                publish(publication, &program)?;
                if trace_terminal {
                    self.work.terminal_recorded =
                        Some(if claimed { "issuer_claim" } else { "worker" });
                }
                program
            }
        };
        Ok(program)
    }
}
