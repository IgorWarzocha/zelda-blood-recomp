//! Bind retirement to the last consumer in the already-admitted suffix,
//! before any unrelated guest wait later in the same batch.
use super::*;
use crate::graphics::guest_memory::PoolUse;
use std::collections::BTreeMap;

#[derive(Clone)]
pub(in crate::graphics) struct PoolIssue(Issue);

impl PoolIssue {
    pub(super) fn from_issue(issue: Issue) -> Self {
        Self(issue)
    }

    pub fn ready(&self) -> Result<bool, BootFault> {
        Ok(self.0.receipt()?.is_some())
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct Cuts(Option<Box<BTreeMap<usize, Issue>>>);

impl Cuts {
    fn arm_at(&mut self, at: usize) -> PoolIssue {
        PoolIssue(
            self.0
                .get_or_insert_with(Box::default)
                .entry(at)
                .or_insert_with(Issue::pending)
                .clone(),
        )
    }

    pub(super) fn publish(
        &mut self,
        point: usize,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        native: &mut Ready,
    ) -> Result<(), BootFault> {
        let Some(cuts) = &mut self.0 else {
            return Ok(());
        };
        while cuts.first_key_value().is_some_and(|(&at, _)| at <= point) {
            flush(queue, gpu, native, "pool-retirement")?;
            let (_, issue) = cuts.pop_first().unwrap();
            gpu.publish(&issue, queue.tail.clone())?;
        }
        Ok(())
    }
}

impl Point {
    fn pool_use(&self, query: &PoolUse<'_>) -> bool {
        match self {
            Self::Event(action) => action.word().backing_serial() == query.serial(),
            Self::Scene(marker) => marker.refers_to(query),
            Self::Conditional { test, .. } => test.refers_to(query),
            Self::ConditionalBatch { gates, .. } => {
                gates.iter().any(|(_, test)| test.refers_to(query))
            }
            _ => false,
        }
    }
}

fn last_use(
    list: Commands<'_>,
    program: usize,
    point: usize,
    query: &PoolUse<'_>,
    mandatory_only: bool,
) -> Option<usize> {
    let last_program = list.programs[program..]
        .iter()
        .rposition(|p| {
            if mandatory_only {
                p.refers_to_mandatory(query)
            } else {
                p.refers_to(query)
            }
        })
        .map(|offset| {
            let position = list.program_base + program + offset;
            point + list.points[point..].partition_point(|(at, _)| *at <= position)
        });
    for (position, (_, operation)) in list.points[point..].iter().enumerate().rev() {
        let after = point + position + 1;
        if last_program.is_some_and(|program| program >= after) {
            break;
        }
        if operation.pool_use(query) {
            return Some(after);
        }
    }
    last_program
}

/// Inspect only after the original admission query has already rejected this
/// list. Keep the last-consumer order and print typed positions, never addresses.
fn failure_context(list: Commands<'_>, query: &PoolUse<'_>) -> String {
    let program = list
        .programs
        .iter()
        .rposition(|p| p.refers_to_mandatory(query));
    let program_cut = program.map(|position| {
        list.points
            .partition_point(|(at, _)| *at <= list.program_base + position)
    });
    for (index, (_, operation)) in list.points.iter().enumerate().rev() {
        if program_cut.is_some_and(|cut| cut >= index + 1) {
            break;
        }
        if !operation.pool_use(query) {
            continue;
        }
        return match operation {
            Point::Event(_) => format!("point={index} kind=event"),
            Point::Conditional { .. } | Point::ConditionalBatch { .. } => {
                format!("point={index} kind=predicate")
            }
            Point::Scene(marker) => {
                let kind = match &**marker {
                    native_scene::Marker::Origin(_) => "scene_origin",
                    native_scene::Marker::Composite { .. } => "scene_composite",
                    native_scene::Marker::Compute { .. } => "scene_compute",
                };
                format!("point={index} kind={kind}")
            }
            _ => format!("point={index} kind=other"),
        };
    }
    program.map_or_else(
        || "dependency_unavailable".to_owned(),
        |index| {
            format!(
                "program={index} dependency={:?}",
                list.programs[index].resource_match(query)
            )
        },
    )
}

impl Cuts {
    pub(in crate::graphics::guest_commands) fn arm(
        &mut self,
        commands: Commands<'_>,
        program: usize,
        point: usize,
        query: &PoolUse<'_>,
    ) -> Option<PoolIssue> {
        last_use(commands, program, point, query, false).map(|end| self.arm_at(end))
    }

    pub(in crate::graphics::guest_commands) fn check_new(
        native: Commands<'_>,
        resources: &Resources,
    ) -> Result<(), BootFault> {
        resources.for_closing(|query| {
            if let Some(cut) = last_use(native, 0, 0, query, true) {
                return Err(fault((
                    "NVN submission uses pool already closing",
                    query.serial(),
                    format!(
                        "cut={cut} closing_cuts={:?} {}",
                        query.closing_cuts(),
                        failure_context(native, query)
                    ),
                )));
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
        let mut wake_queues = Vec::new();
        for (&address, queue) in &mut self.queues {
            let mut found = false;
            for work in queue.work.iter_mut().rev() {
                let issue = match work {
                    Work::Preparing(prepared) => prepared.cut(pool)?,
                    Work::Present { job, end } => job
                        .as_ref()
                        .filter(|job| job.refers_to(pool))
                        .map(|_| PoolIssue(end.clone())),
                    Work::Wait { .. } => None,
                };
                if let Some(issue) = issue {
                    issues.push(issue);
                    found = true;
                    break;
                }
            }
            if !found && let Some(issue) = queue.ready.cut(pool) {
                issues.push(issue);
                wake_queues.push(address);
            }
        }
        if !wake_queues.is_empty() {
            for address in wake_queues {
                self.pending.insert(address);
            }
            self.wake.notify();
        }
        Ok(issues)
    }
}
