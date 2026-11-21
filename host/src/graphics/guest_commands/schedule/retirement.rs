//! Bind retirement to the last consumer in the already-admitted suffix,
//! before any unrelated guest wait later in the same batch.
use super::*;
use crate::graphics::guest_memory::PoolUse;
use std::collections::BTreeMap;

#[derive(Clone)]
pub(in crate::graphics) struct PoolIssue(Issue);

impl PoolIssue {
    pub fn ready(&self) -> Result<bool, BootFault> {
        Ok(self.0.receipt()?.is_some())
    }
}

type Position = (usize, usize);

#[derive(Default)]
pub(super) struct Cuts(BTreeMap<Position, Issue>);

impl Cuts {
    fn arm(&mut self, at: Position) -> PoolIssue {
        PoolIssue(self.0.entry(at).or_insert_with(Issue::pending).clone())
    }

    pub(super) fn publish(
        &mut self,
        list: usize,
        point: usize,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        native: &mut Cow<'_, [nvn::Program]>,
    ) -> Result<(), BootFault> {
        while self
            .0
            .first_key_value()
            .is_some_and(|(&at, _)| at <= (list, point))
        {
            flush(queue, gpu, native, "pool-retirement")?;
            let (_, issue) = self.0.pop_first().unwrap();
            gpu.publish(&issue, queue.tail.clone())?;
        }
        Ok(())
    }
}

impl Point {
    fn pool_use(&self, query: &PoolUse<'_>) -> Result<bool, BootFault> {
        Ok(match self {
            Self::Event(action) => action.word().backing_serial() == query.serial(),
            Self::Scene(marker) => marker.refers_to(query),
            Self::Pipeline(recording) => recording.refers_to(query)?,
            Self::Conditional { test, .. } => test.refers_to(query),
            _ => false,
        })
    }
}

fn last_use(
    list: &Native,
    program: usize,
    point: usize,
    query: &PoolUse<'_>,
) -> Result<Option<usize>, BootFault> {
    let last_program = list.programs[program..]
        .iter()
        .rposition(|p| p.refers_to(query))
        .map(|offset| {
            let position = program + offset;
            point + list.points[point..].partition_point(|(at, _)| *at <= position)
        });
    for (position, (_, operation)) in list.points[point..].iter().enumerate().rev() {
        let after = point + position + 1;
        if last_program.is_some_and(|program| program >= after) {
            break;
        }
        if operation.pool_use(query)? {
            return Ok(Some(after));
        }
    }
    Ok(last_program)
}

impl Batch {
    pub(in crate::graphics::guest_commands) fn cut(
        &mut self,
        query: &PoolUse<'_>,
    ) -> Result<Option<PoolIssue>, BootFault> {
        for (offset, list) in self.lists[self.list..].iter().enumerate().rev() {
            let (program, point) = if offset == 0 {
                (self.program, self.point)
            } else {
                (0, 0)
            };
            if let Some(end) = last_use(list, program, point, query)? {
                return Ok(Some(self.retiring.arm((self.list + offset, end))));
            }
        }
        Ok(None)
    }

    pub(in crate::graphics::guest_commands) fn check_new(
        lists: &[Arc<Native>],
        resources: &Resources,
    ) -> Result<(), BootFault> {
        resources.for_closing(|query| {
            for list in lists {
                if last_use(list, 0, 0, query)?.is_some() {
                    return Err(fault((
                        "NVN submission uses pool already closing",
                        query.serial(),
                    )));
                }
            }
            Ok(())
        })
    }
}

impl State {
    pub(in crate::graphics) fn pool_retirement(
        &mut self,
        pool: &PoolUse<'_>,
    ) -> Result<Vec<PoolIssue>, BootFault> {
        let mut issues = Vec::new();
        for queue in self.queues.values_mut() {
            for work in queue.work.iter_mut().rev() {
                let issue = match work {
                    Work::Batch(batch) => batch.cut(pool)?,
                    Work::Preparing(reservation) => reservation.cut(pool)?,
                    Work::Wait { .. } => None,
                };
                if let Some(issue) = issue {
                    issues.push(issue);
                    break;
                }
            }
        }
        Ok(issues)
    }
}
