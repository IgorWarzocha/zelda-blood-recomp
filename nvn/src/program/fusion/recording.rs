//! The ordered linker publishes fully qualified groups to recorders, then
//! consumes their products in physical issue order.
use super::{Device, Error, Fragment, Program};
use crate::{PreparedMetadata, RecordingPool, program::Compiled};
use std::collections::VecDeque;

const MAX_RECORDINGS: usize = 8;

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

    fn record(self, device: &Device) -> (Result<Program, Error>, u64) {
        encode(self, |group| {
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
    record: impl FnOnce(Group) -> Result<Program, Error>,
) -> (Result<Program, Error>, u64) {
    let begin = platform::frame_trace::configured().then(platform::frame_trace::now_ns);
    let result = record(group);
    let ns = begin.map_or(0, |begin| {
        platform::frame_trace::now_ns().saturating_sub(begin)
    });
    (result, ns)
}

type Encoding = PreparedMetadata<(Result<Program, Error>, u64)>;
type Publication = Option<(Program, super::super::ordered::Key)>;

enum Output {
    Ready(Program),
    Encoding {
        job: Encoding,
        publication: Publication,
    },
}

fn publish(publication: Publication, program: &Program) -> Result<(), Error> {
    if let Some((source, key)) = publication
        && program.0.encoding()?.generated_use().is_none()
        && let crate::program::Product::Linking(cache) = &source.0.product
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
    pub(super) claimed: usize,
    pub(super) service_ns: u64,
    pub(super) join_ns: u64,
}

#[derive(Default)]
pub(super) struct Ordered {
    pub(super) programs: Vec<Program>,
    pub(super) work: Work,
    pending: VecDeque<Output>,
    outstanding: usize,
    failure: Option<Error>,
}

impl Ordered {
    pub(super) fn len(&self) -> usize {
        self.programs.len() + self.pending.len()
    }

    pub(super) fn start(
        &mut self,
        device: &Device,
        pool: &RecordingPool,
        group: Group,
        publication: Publication,
    ) -> Result<(), Error> {
        self.drain_ready()?;
        if self.outstanding == MAX_RECORDINGS {
            self.next()?;
            self.drain_ready()?;
        }
        self.work.singleton_cache_jobs += usize::from(publication.is_some());
        self.work.oversize_jobs += usize::from(group.operations() > super::MAX_OPS);
        let count = 1 + group.tail.len();
        let context = device.context().clone();
        let clock = device.timestamps.as_ref().map(|clock| clock.engine.clone());
        let tapes = device.native_tapes.clone();
        let revision = device.maps.revision();
        if self.work.submitted == 0 && platform::frame_trace::configured() {
            self.work.first_offer_ns = platform::frame_trace::now_ns();
        }
        let job = pool.prepare_claimable("ordered_encoding", count, move || {
            encode(group, |group| {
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
        self.pending
            .push_back(Output::Encoding { job, publication });
        self.outstanding += 1;
        self.work.submitted += 1;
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
        independent: bool,
        publication: Publication,
    ) -> Result<Program, Error> {
        if !independent {
            // Scene/window recording still consumes its ordered host state.
            self.drain()?;
        }
        self.work.inline_jobs += 1;
        let (product, ns) = group.record(device);
        self.work.service_ns += ns;
        // Issue can encode the independent tail while workers finish earlier
        // groups, but an earlier failure still wins.
        self.drain()?;
        let program = product?;
        publish(publication, &program)?;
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
            self.next()?;
        }
        Ok(())
    }

    fn drain_ready(&mut self) -> Result<(), Error> {
        while self.pending.front().is_some_and(|slot| match slot {
            Output::Ready(_) => true,
            Output::Encoding { job, .. } => job.ready(),
        }) {
            self.next()?;
        }
        Ok(())
    }

    fn next(&mut self) -> Result<(), Error> {
        let program = match self.take_next() {
            Ok(program) => program,
            Err(error) => {
                self.failure = Some(error.clone());
                return Err(error);
            }
        };
        self.programs.push(program);
        Ok(())
    }

    fn take_next(&mut self) -> Result<Program, Error> {
        let program = match self.pending.pop_front().unwrap() {
            Output::Ready(program) => program,
            Output::Encoding { job, publication } => {
                self.outstanding -= 1;
                let begin = platform::frame_trace::configured().then(platform::frame_trace::now_ns);
                let (result, claimed) = job.finish_claimed();
                self.work.claimed += usize::from(claimed);
                if !claimed && let Some(begin) = begin {
                    self.work.join_ns += platform::frame_trace::now_ns().saturating_sub(begin);
                }
                let (program, ns) = result?;
                self.work.service_ns += ns;
                let program = program?;
                // Recording owns immutable inputs only. Cache mutation and its
                // possible failure stay at this occurrence's ordered result.
                publish(publication, &program)?;
                program
            }
        };
        Ok(program)
    }
}
