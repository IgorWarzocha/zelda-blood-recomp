//! Bounded provenance for original topology and its compiled projection.
use super::{ExecutionPlan, Launch, List, Part, Point};
use std::{slice, time::Instant};

const EVENT: &str = "nvn_execution_topology";
const PART_LIMIT: usize = 65_536;
const CHILD_SAMPLE: usize = 32;
const OP_KINDS: &str =
    "draw,dispatch,sample_report,sample_reset,clear,texture,barrier,engine,point,native";
type Ops = [usize; 10];

struct Frame<'a> {
    parts: slice::Iter<'a, Part>,
    state_subtree: bool,
    // First full traversal supplies counts for this immutable child.
    sample: Option<(usize, Ops)>,
}

fn operation(part: &Part) -> Option<usize> {
    Some(match part {
        Part::Launch { operation, .. } => match operation {
            Launch::Draw(_) => 0,
            Launch::Dispatch(_) => 1,
            Launch::Samples(Some(_)) => 2,
            Launch::Samples(None) => 3,
            Launch::Clear(_) => 4,
            Launch::Texture(_) => 5,
        },
        Part::Barrier(_) => 6,
        Part::Point(Point::Engine(_)) => 7,
        Part::Point(_) => 8,
        Part::Native(_) => 9,
        Part::Call { .. } => return None,
    })
}

pub(super) fn start() -> Option<Instant> {
    platform::frame_trace::event_enabled(EVENT).then(Instant::now)
}

pub(super) fn finished(start: Instant, list: &List, plan: &ExecutionPlan, locals: usize) {
    let compile_ns = start.elapsed().as_nanos();
    let mut stack = vec![Frame {
        parts: list.parts.iter(),
        state_subtree: false,
        sample: None,
    }];
    let mut child_ids = [(0, 0); CHILD_SAMPLE];
    let mut child_ops = [("", None::<Ops>); CHILD_SAMPLE];
    let mut ops = Ops::default();
    let mut sampled = 0;
    let mut unsampled_calls = 0;
    let mut visited = 0;
    let mut direct_calls = 0;
    let mut inline_calls = 0;
    let mut state_calls = 0;
    let mut state_elided_steps = 0;
    let mut opaque_calls = 0;
    let mut depth = 0;
    while let Some(frame) = stack.last_mut() {
        let Some(part) = frame.parts.next() else {
            if let Some((index, before)) = frame.sample {
                child_ops[index].1 = Some(std::array::from_fn(|kind| ops[kind] - before[kind]));
            }
            stack.pop();
            continue;
        };
        if visited == PART_LIMIT {
            break;
        }
        visited += 1;
        let state_subtree = frame.state_subtree;
        // The old projection emitted a row per Part under the entire
        // state-only subtree, including nested call boundaries.
        state_elided_steps += usize::from(state_subtree);
        if let Some(kind) = operation(part) {
            ops[kind] += 1;
            continue;
        }
        let Part::Call { list: child, .. } = part else {
            unreachable!()
        };
        direct_calls += usize::from(stack.len() == 1);
        let mut sample = None;
        if let Some((_, count)) = child_ids[..sampled]
            .iter_mut()
            .find(|(id, _)| *id == child.id)
        {
            *count += 1;
        } else if sampled < child_ids.len() {
            child_ids[sampled] = (child.id, 1);
            sample = Some((sampled, ops));
            child_ops[sampled].0 = if child.inline_launches {
                "inline"
            } else if child.state_only.is_some() {
                "state"
            } else {
                "opaque"
            };
            sampled += 1;
        } else {
            unsampled_calls += 1;
        }
        if child.inline_launches || child.state_only.is_some() {
            if child.inline_launches {
                inline_calls += 1;
            } else {
                state_calls += 1;
                if !state_subtree && child.state_only == Some(None) {
                    state_elided_steps += 1;
                }
            }
            depth = depth.max(stack.len());
            stack.push(Frame {
                parts: child.parts.iter(),
                state_subtree: state_subtree || child.state_only.is_some(),
                sample,
            });
        } else {
            opaque_calls += 1;
        }
    }
    platform::frame_trace::event(
        EVENT,
        format_args!(
            "list={} plan={} control={:?} compile_ns={compile_ns} direct_parts={} direct_calls={direct_calls} inline_calls={inline_calls} state_calls={state_calls} state_elided_steps={state_elided_steps} opaque_calls={opaque_calls} depth={depth} visited={visited} complete={} locals={locals} captured_sources={} unsampled_calls={unsampled_calls} inclusive_op_kinds={OP_KINDS} child_ops={:?} child_id_counts={:?}",
            list.id,
            plan as *const ExecutionPlan as usize,
            list.control,
            list.parts.len(),
            stack.is_empty(),
            list.sources.len(),
            &child_ops[..sampled],
            &child_ids[..sampled],
        ),
    );
}
