//! One native action consumes adjacent compatible original draw records.
use super::super::stream::Entry;
use super::{identity::Identity, plan::Kind};
use crate::execute::Launch;

pub(super) fn feedback(first: &Launch, next: &Launch) -> bool {
    next.image_uses().iter().any(|read| {
        !read.attachment_only
            && first.image_uses().iter().any(|target| {
                target.attachment_only
                    && target.writes()
                    && target.surface.0.handle == read.surface.0.handle
            })
    })
}

pub(super) fn form(input: &mut Identity, entries: &[Entry<'_>], limit: u32) {
    input.regions = input.draws.len() as u64;
    let mut head = 0;
    for next in 1..input.draws.len() {
        let first = input.draws[head];
        let tail = input.draws[next];
        let Kind::Draw {
            count,
            gate,
            counter,
            ..
        } = &input.kinds[first]
        else {
            unreachable!()
        };
        // Every original non-draw, observation and output dependency remains
        // a cut. Source boundaries alone impose no execution dependency.
        let adjacent = first + *count as usize == tail
            && *count < limit
            && matches!(&input.kinds[tail], Kind::Draw {
                gate: next_gate,
                counter: next_counter,
                copy_gate: false,
                gate_flush: false,
                flush: false,
                ..
            } if next_gate == gate && next_counter == counter);
        let first_launch = input.launch(entries, head);
        let next_launch = input.launch(entries, next);
        if adjacent
            && first_launch
                .generated_identity()
                .unwrap()
                .matches_proof(next_launch)
            && !feedback(first_launch, next_launch)
            && !feedback(next_launch, first_launch)
        {
            // The existing Kind identity retains this partition. A reused
            // tape must match it as well as every current counter and state.
            let next_scope = next_launch.buffer_scope();
            let Kind::Draw { count, scope, .. } = &mut input.kinds[first] else {
                unreachable!()
            };
            *count += 1;
            scope.join(next_scope);
            let Kind::Draw { fixed, count, .. } = &mut input.kinds[tail] else {
                unreachable!()
            };
            *fixed = None;
            *count = 0;
            input.regions -= 1;
        } else {
            head = next;
        }
    }
}
