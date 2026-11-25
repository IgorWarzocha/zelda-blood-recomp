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

#[derive(Default)]
pub(super) struct Cuts(BTreeMap<usize, Issue>);

impl Cuts {
    fn arm(&mut self, at: usize) -> PoolIssue {
        PoolIssue(self.0.entry(at).or_insert_with(Issue::pending).clone())
    }

    pub(super) fn publish(
        &mut self,
        point: usize,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        native: &mut Ready,
    ) -> Result<(), BootFault> {
        while self.0.first_key_value().is_some_and(|(&at, _)| at <= point) {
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

/// Inspect only after the original admission query has already rejected this
/// list. Keep the last-consumer order and print typed positions, never addresses.
fn failure_context(list: &Native, query: &PoolUse<'_>) -> String {
    let program = list.programs.iter().rposition(|p| p.refers_to(query));
    let program_cut =
        program.map(|position| list.points.partition_point(|(at, _)| *at <= position));
    for (index, (_, operation)) in list.points.iter().enumerate().rev() {
        if program_cut.is_some_and(|cut| cut >= index + 1) {
            break;
        }
        match operation.pool_use(query) {
            Ok(false) => continue,
            Err(_) => return format!("point={index} dependency_query_failed"),
            Ok(true) => {}
        }
        return match operation {
            Point::Pipeline(pending) => match pending.resource_match(query) {
                Ok(dependency) => format!("point={index} pipeline={dependency:?}"),
                Err(_) => format!("point={index} pipeline_dependency_query_failed"),
            },
            Point::Event(_) => format!("point={index} kind=event"),
            Point::Conditional { .. } => format!("point={index} kind=predicate"),
            Point::Scene(marker) => {
                let kind = match &**marker {
                    native_scene::Marker::WorldDepth(_) => "scene_world_depth_probe",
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

impl Prefix {
    pub(in crate::graphics::guest_commands) fn cut(
        &mut self,
        query: &PoolUse<'_>,
    ) -> Result<Option<PoolIssue>, BootFault> {
        Ok(last_use(&self.native, self.program, self.point, query)?
            .map(|end| self.retiring.arm(end)))
    }

    pub(in crate::graphics::guest_commands) fn check_new(
        native: &Native,
        resources: &Resources,
    ) -> Result<(), BootFault> {
        resources.for_closing(|query| {
            if let Some(cut) = last_use(native, 0, 0, query)? {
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
        for queue in self.queues.values_mut() {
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
                    break;
                }
            }
        }
        Ok(issues)
    }
}
