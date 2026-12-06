//! The ordered linker publishes fully qualified groups to recorders, then
//! consumes their products in physical issue order.
use super::{Device, Error, FragmentSpec, Program};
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
    TailOverlap,
    NoPool,
    OrderedState,
}

impl Inline {
    fn label(self) -> &'static str {
        match self {
            Self::FullWindow => "inline_full_window",
            Self::TailOverlap => "inline_tail_overlap",
            Self::NoPool => "inline_no_pool",
            Self::OrderedState => "inline_ordered_state",
        }
    }
}

pub(super) struct Group {
    pub(super) first: FragmentSpec,
    pub(super) tail: Box<[FragmentSpec]>,
}

impl Group {
    pub(super) fn can_record_independently(&self) -> bool {
        self.first.source().can_record_independently()
            && self
                .tail
                .iter()
                .all(|f| f.source().can_record_independently())
    }

    pub(super) fn is_readonly_buffers(&self) -> bool {
        self.first.is_readonly_buffers() && self.tail.iter().all(FragmentSpec::is_readonly_buffers)
    }

    fn operations(&self) -> usize {
        self.first.op_count() + self.tail.iter().map(FragmentSpec::op_count).sum::<usize>()
    }

    fn resolve_and_build(
        self,
        prep: &crate::preparation::Shared,
        revision: u64,
        clock: Option<&std::sync::Arc<crate::timestamp::Engine>>,
        tapes: Option<&std::sync::Arc<crate::program::tapes::Cache>>,
    ) -> Result<Program, Error> {
        let first = self.first.resolve(prep)?;
        let tail = self
            .tail
            .into_vec()
            .into_iter()
            .map(|spec| spec.resolve(prep))
            .collect::<Result<Box<[_]>, _>>()?;
        Compiled::build_streams(&prep.ctx, first, tail, revision, clock, tapes)
    }

    fn record(
        self,
        device: &Device,
        trace: Option<Trace>,
        tail_host_release: bool,
        defer_tail_outputs: bool,
        entry_mode: crate::program::stream::EntryBarrierMode,
    ) -> (Result<Program, Error>, bool) {
        crate::program::stream::with_ordered_encoding(
            tail_host_release,
            defer_tail_outputs,
            entry_mode,
            || {
                encode(self, trace, |group| {
                    group.resolve_and_build(
                        &device.preparation.0,
                        device.maps.revision(),
                        device.timestamps.as_ref().map(|clock| &clock.engine),
                        Some(&device.native_tapes),
                    )
                })
            },
        )
    }
}

fn encode(
    group: Group,
    trace: Option<Trace>,
    record: impl FnOnce(Group) -> Result<Program, Error>,
) -> Result<Program, Error> {
    let begin = trace.as_ref().map(|_| platform::frame_trace::now_ns());
    let begin_cpu = trace
        .as_ref()
        .and_then(|_| platform::frame_trace::thread_cpu_ns());
    let result = record(group);
    if let (Some(trace), Some(begin)) = (trace, begin) {
        let end = platform::frame_trace::now_ns();
        let cpu = begin_cpu
            .zip(platform::frame_trace::thread_cpu_ns())
            .map(|(before, after)| after.saturating_sub(before));
        platform::frame_trace::event(
            ENCODING_EVENT,
            format_args!(
                "cut={} ordinal={} operations={} fragments={} inline_offer={} terminal={} route={} begin_ns={begin} end_ns={end} cpu_ns={} cpu_available={} ok={}",
                trace.cut,
                trace.ordinal,
                trace.operations,
                trace.fragments,
                trace.inline.is_some(),
                trace.terminal,
                trace.inline.map_or("offered", Inline::label),
                cpu.unwrap_or(0),
                cpu.is_some(),
                result.is_ok(),
            ),
        );
    }
    result
}

type Encoding = PreparedMetadata<(Result<Program, Error>, bool)>;
type Publication = Option<(Program, super::super::encodings::Key)>;

enum Output {
    Ready(Program, bool),
    Encoding {
        job: Encoding,
        publication: Publication,
    },
}

fn publish(publication: Publication, program: &Program) -> Result<(), Error> {
    if let Some((source, key)) = publication {
        let encoding = program.0.encoding()?;
        if encoding.generated_use().is_none()
            && encoding.execution_bytes.is_none()
            && encoding.samples.has_no_trailing()
            && let crate::program::Product::Linking(Some(cache)) = &source.0.product
        {
            cache.insert(key, program)?;
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Ordered {
    pub(super) programs: Vec<Program>,
    pub(super) tail_host_raw_released: bool,
    trace_cut: u64,
    trace_ordinal: usize,
    pending: VecDeque<Output>,
    outstanding: usize,
    failure: Option<Error>,
}

impl Ordered {
    fn encoding_trace(
        &mut self,
        group: &Group,
        inline: Option<Inline>,
        terminal: bool,
    ) -> Option<Trace> {
        if !platform::frame_trace::event_enabled(ENCODING_EVENT) {
            return None;
        }
        if self.trace_cut == 0 {
            self.trace_cut = NEXT_TRACE_CUT.fetch_add(1, Ordering::Relaxed);
        }
        let ordinal = self.trace_ordinal;
        self.trace_ordinal += 1;
        Some(Trace {
            cut: self.trace_cut,
            ordinal,
            operations: group.operations(),
            fragments: 1 + group.tail.len(),
            inline,
            terminal,
        })
    }

    pub(super) fn len(&self) -> usize {
        self.programs.len() + self.pending.len()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn offer(
        &mut self,
        device: &Device,
        pool: &RecordingPool,
        group: Group,
        publication: Publication,
        required: bool,
        defer_tail_outputs: bool,
        entry_mode: crate::program::stream::EntryBarrierMode,
    ) -> Result<(), Error> {
        self.drain_ready()?;
        let capacity = CommandCapacity::current();
        let small_tail = 1 + group.tail.len() <= 2 && group.operations() <= 64;
        if required
            && self.outstanding > 0
            && (self.outstanding >= capacity.ordered_recordings || small_tail)
        {
            // Earlier groups are already running on workers. Record only a tiny
            // terminal tail (or full-window overflow) inline so nvn-queue-progr
            // never stalls encoding a large command-buffer group synchronously.
            let reason = if self.outstanding >= capacity.ordered_recordings {
                Inline::FullWindow
            } else {
                Inline::TailOverlap
            };
            let (program, released) = self.record_inline(
                device,
                group,
                reason,
                publication,
                true,
                defer_tail_outputs,
                entry_mode,
            )?;
            self.lend_with_release(program, released);
            return Ok(());
        }
        if self.outstanding >= capacity.ordered_recordings {
            self.next()?;
            self.drain_ready()?;
        }
        let trace = self.encoding_trace(&group, None, required);
        let count = 1 + group.tail.len();
        let prep = device.preparation.0.clone();
        let clock = device.timestamps.as_ref().map(|clock| clock.engine.clone());
        let tapes = device.native_tapes.clone();
        let revision = device.maps.revision();
        let tail_host_release = required && publication.is_none();
        // Ordered encoding is always on the live submission critical path; give it
        // required priority on the worker pool ahead of speculative preparation.
        let job = pool.prepare_claimable("ordered_encoding", count, true, move || {
            crate::program::stream::with_ordered_encoding(
                tail_host_release,
                defer_tail_outputs,
                entry_mode,
                || {
                    encode(group, trace, |group| {
                        group.resolve_and_build(&prep, revision, clock.as_ref(), Some(&tapes))
                    })
                },
            )
        });
        self.pending
            .push_back(Output::Encoding { job, publication });
        self.outstanding += 1;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_inline(
        &mut self,
        device: &Device,
        group: Group,
        reason: Inline,
        publication: Publication,
        terminal: bool,
        defer_tail_outputs: bool,
        entry_mode: crate::program::stream::EntryBarrierMode,
    ) -> Result<(Program, bool), Error> {
        if matches!(reason, Inline::OrderedState) {
            // Scene/window recording still consumes its ordered host state.
            self.drain()?;
        }
        let trace = self.encoding_trace(&group, Some(reason), terminal);
        let tail_host_release = terminal && publication.is_none();
        let (product, released) = group.record(
            device,
            trace,
            tail_host_release,
            defer_tail_outputs,
            entry_mode,
        );
        // Issue can encode the independent tail while workers finish earlier
        // groups, but an earlier failure still wins.
        self.drain()?;
        let program = product?;
        publish(publication, &program)?;
        Ok((program, released))
    }

    pub(super) fn lend(&mut self, program: Program) {
        self.lend_with_release(program, false);
    }

    pub(super) fn lend_with_release(&mut self, program: Program, released: bool) {
        if self.pending.is_empty() {
            self.programs.push(program);
            self.tail_host_raw_released = released;
        } else {
            self.pending.push_back(Output::Ready(program, released));
        }
    }

    pub(super) fn drain(&mut self) -> Result<(), Error> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        while !self.pending.is_empty() {
            self.next()?;
        }
        Ok(())
    }

    fn drain_ready(&mut self) -> Result<(), Error> {
        while self.pending.front().is_some_and(|slot| match slot {
            Output::Ready(..) => true,
            Output::Encoding { job, .. } => job.ready(),
        }) {
            self.next()?;
        }
        Ok(())
    }

    fn next(&mut self) -> Result<(), Error> {
        let (program, released) = match self.take_next() {
            Ok(result) => result,
            Err(error) => {
                self.failure = Some(error.clone());
                return Err(error);
            }
        };
        self.programs.push(program);
        self.tail_host_raw_released = released;
        Ok(())
    }

    fn take_next(&mut self) -> Result<(Program, bool), Error> {
        let result = match self.pending.pop_front().unwrap() {
            Output::Ready(program, released) => (program, released),
            Output::Encoding { job, publication } => {
                self.outstanding -= 1;
                let (result, _) = job.finish_claimed();
                let (result, released) = result?;
                let program = result?;
                // Recording owns immutable inputs only. Cache mutation and its
                // possible failure stay at this occurrence's ordered result.
                publish(publication, &program)?;
                (program, released)
            }
        };
        Ok(result)
    }
}
