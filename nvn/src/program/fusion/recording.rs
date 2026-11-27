//! The ordered linker publishes fully qualified groups to recorders, then
//! consumes their products in physical issue order.
use super::{Device, Error, Fragment, Program};
use crate::{CommandCapacity, PreparedMetadata, RecordingPool, program::Compiled};
use std::collections::VecDeque;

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
        input_bytes: usize,
    },
}

struct Slot {
    // Exclusive index in the original linked sequence, including seed and
    // compare programmes. Never derived from the command-buffer count.
    logical_end: usize,
    output: Output,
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
    pub(super) logical_end: usize,
    pub(super) work: Work,
    pending: VecDeque<Slot>,
    outstanding: usize,
    outstanding_input_bytes: usize,
    failure: Option<Error>,
}

impl Ordered {
    pub(super) fn len(&self) -> usize {
        self.programs.len() + self.pending.len()
    }

    pub(super) fn ready_worker_prefix(&self) -> usize {
        if self.work.submitted != 0
            && self.pending.iter().rev().all(|slot| match &slot.output {
                Output::Ready(_) => true,
                Output::Encoding { job, .. } => job.ready(),
            })
        {
            self.len()
        } else {
            0
        }
    }

    pub(super) fn start(
        &mut self,
        device: &Device,
        pool: &RecordingPool,
        logical_end: usize,
        group: Group,
        publication: Publication,
    ) -> Result<(), Error> {
        self.drain_ready()?;
        let capacity = CommandCapacity::current();
        if self.outstanding >= capacity.ordered_recordings {
            self.work.full += 1;
            self.next(true)?;
            self.drain_ready()?;
        }
        self.work.singleton_cache_jobs += usize::from(publication.is_some());
        self.work.oversize_jobs += usize::from(group.operations() > capacity.group_operations);
        let input_bytes = if platform::frame_trace::configured() {
            group.owned_input_bytes() + publication.as_ref().map_or(0, |(_, key)| key.owned_bytes())
        } else {
            0
        };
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
        self.pending.push_back(Slot {
            logical_end,
            output: Output::Encoding {
                job,
                publication,
                input_bytes,
            },
        });
        self.outstanding += 1;
        self.outstanding_input_bytes += input_bytes;
        self.work.peak_jobs = self.work.peak_jobs.max(self.outstanding);
        self.work.peak_input_bytes = self.work.peak_input_bytes.max(self.outstanding_input_bytes);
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

    pub(super) fn lend(&mut self, logical_end: usize, program: Program) {
        if self.pending.is_empty() {
            self.programs.push(program);
            self.logical_end = logical_end;
        } else {
            self.pending.push_back(Slot {
                logical_end,
                output: Output::Ready(program),
            });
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
        while self.pending.front().is_some_and(|slot| match &slot.output {
            Output::Ready(_) => true,
            Output::Encoding { job, .. } => job.ready(),
        }) {
            self.next(false)?;
        }
        Ok(())
    }

    fn next(&mut self, full: bool) -> Result<(), Error> {
        let Slot {
            logical_end,
            output,
        } = self.pending.pop_front().unwrap();
        let program = match self.take_next(output, full) {
            Ok(program) => program,
            Err(error) => {
                self.failure = Some(error.clone());
                return Err(error);
            }
        };
        self.programs.push(program);
        self.logical_end = logical_end;
        Ok(())
    }

    fn take_next(&mut self, output: Output, full: bool) -> Result<Program, Error> {
        let program = match output {
            Output::Ready(program) => program,
            Output::Encoding {
                job,
                publication,
                input_bytes,
            } => {
                self.outstanding -= 1;
                self.outstanding_input_bytes -= input_bytes;
                let begin = (!job.ready() && platform::frame_trace::configured())
                    .then(platform::frame_trace::now_ns);
                let (result, claimed) = job.finish_claimed();
                self.work.claimed += usize::from(claimed);
                self.work.full_claims += usize::from(full && claimed);
                if !claimed && let Some(begin) = begin {
                    let elapsed = platform::frame_trace::now_ns().saturating_sub(begin);
                    self.work.join_ns += elapsed;
                    if full {
                        self.work.full_join_ns += elapsed;
                    }
                }
                let (program, ns) = result?;
                self.work.service_ns += ns;
                if full && claimed {
                    self.work.full_claim_ns += ns;
                }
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
