//! Ready spans run at the original reservation's exact FIFO position.
//! Empty observation, publication and close share one progress owner.
use super::super::{
    Point,
    list::{Commands, Native, Publication},
    schedule::Cuts,
    sync::{SyncAction, SyncPlan},
};
use super::*;
use crate::graphics::guest_memory::PoolUse;
use std::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicBool, Ordering},
};

pub(in crate::graphics::guest_commands) enum Published {
    Ready,
    Waiting,
    Closed,
    Cancelled,
    Failed(BootFault),
}

struct Span {
    body: Body,
    ordinal: usize,
    retiring: Cuts,
}

enum Body {
    Rows {
        programs: usize,
        points: usize,
        syncs: usize,
    },
    Retained(Arc<Native>),
}

impl Body {
    fn sync_count(&self) -> usize {
        match self {
            Self::Rows { syncs, .. } => *syncs,
            Self::Retained(native) => native.span().sync_count(),
        }
    }
}

/// A publication appends only lengths and actual rows. Preparation keeps its
/// scratch allocations, and issue takes an available run without repacking it.
#[derive(Default)]
pub(in crate::graphics::guest_commands) struct ReadyRun {
    spans: VecDeque<Span>,
    programs: VecDeque<nvn::Program>,
    points: VecDeque<(usize, Point)>,
    syncs: VecDeque<SyncAction>,
}

pub(in crate::graphics::guest_commands) struct IssueSpan<'a> {
    pub commands: Commands<'a>,
    pub ordinal: usize,
    pub sync_count: usize,
    pub syncs: &'a mut VecDeque<SyncAction>,
    pub retiring: &'a mut Cuts,
}

impl ReadyRun {
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    pub fn span_count(&self) -> usize {
        self.spans.len()
    }

    fn append(
        &mut self,
        publication: Publication<'_>,
        syncs: &mut SyncPlan,
        ordinal: usize,
    ) -> Result<(), BootFault> {
        let sync_count = {
            let occurrences = publication.syncs();
            let count = occurrences.len();
            if count != 0 {
                syncs.bind(occurrences, &mut self.syncs)?;
            }
            count
        };
        let body = match publication {
            Publication::Produced(body) => {
                let programs = body.programs.len();
                let points = body.points.len();
                self.programs.extend(body.programs.drain(..));
                self.points.extend(body.points.drain(..));
                body.clear_syncs();
                Body::Rows {
                    programs,
                    points,
                    syncs: sync_count,
                }
            }
            Publication::Borrowed {
                body,
                programs,
                points,
            } => {
                let program_rows = &body.programs[programs..];
                let point_rows = &body.points[points..];
                self.programs.extend(program_rows.iter().cloned());
                self.points.extend(
                    point_rows
                        .iter()
                        .map(|(at, point)| (at - programs, point.clone())),
                );
                Body::Rows {
                    programs: program_rows.len(),
                    points: point_rows.len(),
                    syncs: sync_count,
                }
            }
            Publication::Retained(native) => Body::Retained(native),
        };
        self.spans.push_back(Span {
            body,
            ordinal,
            retiring: Cuts::default(),
        });
        Ok(())
    }

    fn normalize(&mut self) {
        self.programs.make_contiguous();
        self.points.make_contiguous();
    }

    pub fn front(&mut self) -> IssueSpan<'_> {
        let span = self.spans.front_mut().expect("ready span");
        let commands = match &span.body {
            Body::Rows {
                programs, points, ..
            } => Commands {
                programs: &self.programs.as_slices().0[..*programs],
                points: &self.points.as_slices().0[..*points],
                program_base: 0,
            },
            Body::Retained(native) => native.span().commands(),
        };
        IssueSpan {
            commands,
            ordinal: span.ordinal,
            sync_count: span.body.sync_count(),
            syncs: &mut self.syncs,
            retiring: &mut span.retiring,
        }
    }

    pub fn consume(
        &mut self,
        remaining_syncs: usize,
        program_owners: &mut Vec<nvn::Program>,
        point_owners: &mut Vec<(usize, Point)>,
        retained: &mut Vec<Arc<Native>>,
    ) -> usize {
        if remaining_syncs != 0 {
            self.syncs.drain(..remaining_syncs);
        }
        match self.spans.pop_front().expect("consumed ready span").body {
            Body::Rows {
                programs, points, ..
            } => {
                program_owners.extend(self.programs.drain(..programs));
                point_owners.extend(self.points.drain(..points));
                programs
            }
            Body::Retained(native) => {
                let programs = native.span().programs.len();
                retained.push(native);
                programs
            }
        }
    }

    pub fn cut(
        &mut self,
        query: &PoolUse<'_>,
        cursor: (usize, usize),
    ) -> Option<super::super::PoolIssue> {
        let mut programs: &[nvn::Program] = self.programs.make_contiguous();
        let mut points: &[(usize, Point)] = self.points.make_contiguous();
        for (i, span) in self.spans.iter_mut().enumerate().rev() {
            let commands = match &span.body {
                Body::Rows {
                    programs: p,
                    points: q,
                    ..
                } => {
                    let (earlier_programs, span_programs) = programs.split_at(programs.len() - *p);
                    let (earlier_points, span_points) = points.split_at(points.len() - *q);
                    programs = earlier_programs;
                    points = earlier_points;
                    Commands {
                        programs: span_programs,
                        points: span_points,
                        program_base: 0,
                    }
                }
                Body::Retained(native) => native.span().commands(),
            };
            let (program, point) = if i == 0 { cursor } else { (0, 0) };
            if let Some(issue) = span.retiring.arm(commands, program, point, query) {
                return Some(issue);
            }
        }
        None
    }
}

#[derive(Default)]
struct Inbox {
    ready: ReadyRun,
    closed: bool,
    cancelled: bool,
    failure: Option<BootFault>,
}

pub(in crate::graphics::guest_commands) struct Reservation {
    pub end: Issue,
    inbox: Mutex<Inbox>,
    // Written only under `inbox`; the producer also reads it at checkpoints.
    waiting: AtomicBool,
    wake: Arc<crate::native_threads::Wake>,
}

impl Reservation {
    pub(super) fn new(wake: Arc<crate::native_threads::Wake>) -> Arc<Self> {
        Arc::new(Self {
            end: Issue::pending(),
            inbox: Mutex::default(),
            waiting: AtomicBool::new(false),
            wake,
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Inbox>, BootFault> {
        self.inbox
            .lock()
            .map_err(|_| fault("NVN prepared fragment inbox poisoned"))
    }

    pub(super) fn wants_prefix(&self) -> bool {
        // A hint for when to seal. Actual wait registration and publication
        // still serialize under the inbox lock; a missed hint delays only
        // this optional cut.
        self.waiting.load(Ordering::Relaxed)
    }

    pub(super) fn publish(
        &self,
        span: Publication<'_>,
        syncs: &mut SyncPlan,
        ordinal: usize,
        trace: bool,
    ) -> Result<(usize, bool, Option<u64>), BootFault> {
        let (queued, wake, published_ns) = {
            let mut inbox = self.lock()?;
            if inbox.closed {
                return Err(fault(
                    "NVN prepared fragment published after reservation close",
                ));
            }
            // Validate accepted sync occurrences before consuming any. The
            // issuer keeps mutable progress out of producer storage.
            inbox.ready.append(span, syncs, ordinal)?;
            let wake = self.wants_prefix();
            if wake {
                self.waiting.store(false, Ordering::Relaxed);
            }
            (
                inbox.ready.spans.len(),
                wake,
                trace.then(platform::frame_trace::now_ns),
            )
        };
        // Admission wakes the issuer for a new reservation. Afterward only an
        // issuer that observed an empty inbox needs a new wake. A prefix behind
        // an active operation cannot resolve that operation's dependency.
        if wake {
            self.wake.notify();
        }
        Ok((queued, wake, published_ns))
    }

    /// Lend all currently ready spans to the reservation's issue cursor.
    /// A single lock covers the ordered run; neither side waits to fill it.
    pub(in crate::graphics::guest_commands) fn take_ready(
        &self,
        ready: &mut ReadyRun,
    ) -> Result<Published, BootFault> {
        debug_assert!(
            ready.is_empty()
                && ready.programs.is_empty()
                && ready.points.is_empty()
                && ready.syncs.is_empty()
        );
        let mut inbox = self.lock()?;
        Ok(if !inbox.ready.spans.is_empty() {
            std::mem::swap(ready, &mut inbox.ready);
            drop(inbox);
            ready.normalize();
            Published::Ready
        } else if let Some(error) = &inbox.failure {
            Published::Failed(error.clone())
        } else if inbox.cancelled {
            Published::Cancelled
        } else if inbox.closed {
            Published::Closed
        } else {
            self.waiting.store(true, Ordering::Relaxed);
            Published::Waiting
        })
    }

    pub(super) fn close(&self, failure: Option<BootFault>) -> Result<(), BootFault> {
        {
            let mut inbox = self.lock()?;
            inbox.closed = true;
            inbox.failure = failure;
        }
        self.wake.notify();
        Ok(())
    }

    /// Guest and issue owners have retired. Preserve any published prefix and
    /// prior terminal fault; an unissued end remains unsuccessful.
    pub(super) fn cancel(&self) -> Result<(), BootFault> {
        {
            let mut inbox = self.lock()?;
            if !inbox.closed {
                inbox.closed = true;
                inbox.cancelled = true;
            }
        }
        self.wake.notify();
        Ok(())
    }

    pub(in crate::graphics::guest_commands) fn cut(
        &self,
        query: &PoolUse<'_>,
    ) -> Result<Option<super::super::PoolIssue>, BootFault> {
        // Pool retirement holds the metadata writer, so every earlier producer
        // has finished. Include prefixes not yet taken by the issue cursor.
        Ok(self.lock()?.ready.cut(query, (0, 0)))
    }
}
