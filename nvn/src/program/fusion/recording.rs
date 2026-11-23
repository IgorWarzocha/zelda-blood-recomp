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

enum Output {
    Ready(Program),
    Encoding(Encoding),
}

#[derive(Default)]
pub(super) struct Work {
    pub(super) submitted: usize,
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
    ) -> Result<(), Error> {
        self.drain_ready()?;
        if self.outstanding == MAX_RECORDINGS {
            self.next()?;
            self.drain_ready()?;
        }
        let count = 1 + group.tail.len();
        let context = device.context().clone();
        let clock = device.timestamps.as_ref().map(|clock| clock.engine.clone());
        let tapes = device.native_tapes.clone();
        let revision = device.maps.revision();
        if self.work.submitted == 0 && platform::frame_trace::configured() {
            self.work.first_offer_ns = platform::frame_trace::now_ns();
        }
        self.pending
            .push_back(Output::Encoding(pool.prepare_claimable(
                "ordered_encoding",
                count,
                move || {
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
                },
            )));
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
    ) -> Result<Program, Error> {
        if !independent {
            // Cache publication and non-groupable operations remain ordered.
            self.drain()?;
        }
        let (product, ns) = group.record(device);
        self.work.service_ns += ns;
        // Issue can encode the independent tail while workers finish earlier
        // groups, but an earlier failure still wins.
        self.drain()?;
        product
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
            Output::Encoding(job) => job.ready(),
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
            Output::Encoding(job) => {
                self.outstanding -= 1;
                let begin = platform::frame_trace::configured().then(platform::frame_trace::now_ns);
                let (result, claimed) = job.finish_claimed();
                self.work.claimed += usize::from(claimed);
                if !claimed && let Some(begin) = begin {
                    self.work.join_ns += platform::frame_trace::now_ns().saturating_sub(begin);
                }
                let (program, ns) = result?;
                self.work.service_ns += ns;
                program?
            }
        };
        Ok(program)
    }
}
