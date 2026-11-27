//! Bounded provenance for the exact original lists traversed by compilation.
use super::{ExecutionPlan, List, Part};
use std::time::Instant;

const EVENT: &str = "nvn_execution_topology";
const PART_LIMIT: usize = 65_536;
const CHILD_SAMPLE: usize = 32;

pub(super) fn start() -> Option<Instant> {
    platform::frame_trace::event_enabled(EVENT).then(Instant::now)
}

pub(super) fn finished(
    start: Instant,
    list: &List,
    plan: &ExecutionPlan,
    locals: usize,
    symbols: usize,
) {
    let compile_ns = start.elapsed().as_nanos();
    let mut stack = vec![list.parts.iter()];
    let mut child_ids = [(0, 0); CHILD_SAMPLE];
    let mut sampled = 0;
    let mut unsampled_calls = 0;
    let mut visited = 0;
    let mut direct_calls = 0;
    let mut inline_calls = 0;
    let mut state_calls = 0;
    let mut opaque_calls = 0;
    let mut depth = 0;
    while let Some(parts) = stack.last_mut() {
        let Some(part) = parts.next() else {
            stack.pop();
            continue;
        };
        if visited == PART_LIMIT {
            break;
        }
        visited += 1;
        let Part::Call { list: child, .. } = part else {
            continue;
        };
        direct_calls += usize::from(stack.len() == 1);
        if let Some((_, count)) = child_ids[..sampled]
            .iter_mut()
            .find(|(id, _)| *id == child.id)
        {
            *count += 1;
        } else if sampled < child_ids.len() {
            child_ids[sampled] = (child.id, 1);
            sampled += 1;
        } else {
            unsampled_calls += 1;
        }
        if child.inline_launches || child.state_only.is_some() {
            if child.inline_launches {
                inline_calls += 1;
            } else {
                state_calls += 1;
            }
            depth = depth.max(stack.len());
            stack.push(child.parts.iter());
        } else {
            opaque_calls += 1;
        }
    }
    platform::frame_trace::event(
        EVENT,
        format_args!(
            "list={} plan={} control={:?} compile_ns={compile_ns} direct_parts={} direct_calls={direct_calls} inline_calls={inline_calls} state_calls={state_calls} opaque_calls={opaque_calls} depth={depth} visited={visited} complete={} locals={locals} symbols={symbols} unsampled_calls={unsampled_calls} child_id_counts={:?}",
            list.id,
            plan as *const ExecutionPlan as usize,
            list.control,
            list.parts.len(),
            stack.is_empty(),
            &child_ids[..sampled],
        ),
    );
}
