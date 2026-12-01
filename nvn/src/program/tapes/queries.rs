//! Query and image-acquire groups follow guest compatibility, independently
//! of how each original draw is encoded into native commands.
use super::identity::{Kind, feedback};
use crate::program::{images::Images, rendering::Rendering, stream::Entry};
use crate::{Error, commands::Op, context::Context, execute::Launch, samples::Recording};
use ash::vk;

#[derive(Default)]
pub(super) struct Query {
    // Original entries acquired at the query head. Zero means a later action
    // in that same query, including a different native draw encoding.
    count: u32,
    last: bool,
}

impl Query {
    pub(super) fn head(&self) -> bool {
        self.count != 0
    }

    pub(super) fn prepare<'a>(
        &self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        entries: &[Entry<'a>],
        rendering: &mut Rendering<'a>,
        images: &mut Images,
        published_reads: &mut u64,
    ) -> bool {
        if !self.head() {
            return true;
        }
        let group = entries[..self.count as usize].iter().map(|entry| {
            let Op::Launch(launch) = entry.op else {
                unreachable!()
            };
            launch.as_ref()
        });
        let continuation = group
            .clone()
            .try_for_each(|launch| rendering.continuation(launch, images));
        let continued = continuation.is_ok();
        if let Err(cut) = continuation {
            rendering.end(ctx, cmd, cut);
        }
        for (offset, launch) in group.enumerate() {
            let [published, scoped, removed] =
                images.launch(cmd, launch.image_uses(), continued || offset != 0);
            *published_reads += published;
            rendering.work[2] += scoped;
            rendering.work[3] += removed;
        }
        continued
    }

    pub(super) fn count(&self) -> u32 {
        self.count
    }

    pub(super) fn begin(
        &self,
        cmd: vk::CommandBuffer,
        launch: &Launch,
        samples: &mut Recording,
        precise: bool,
    ) -> Result<(), Error> {
        if self.head() {
            samples.begin_draw(cmd, launch.samples.as_ref(), precise)?;
        }
        Ok(())
    }

    pub(super) fn end(&self, cmd: vk::CommandBuffer, samples: &mut Recording) {
        if self.last {
            samples.end_draw(cmd);
        }
    }
}

impl Kind {
    pub(super) fn query(&self) -> Option<&Query> {
        match self {
            Self::Draw { query, .. } | Self::NativeDraw { query, .. } => Some(query),
            _ => None,
        }
    }

    fn query_mut(&mut self) -> &mut Query {
        match self {
            Self::Draw { query, .. } | Self::NativeDraw { query, .. } => query,
            _ => unreachable!(),
        }
    }
}

/// Called only when recording a new physical tape, after DGC action regions
/// are fixed. Retained matches already qualify each member's state and cuts.
pub(super) fn form(kinds: &mut [Kind], entries: &[Entry<'_>]) {
    let (mut head, mut last, mut end) = (None, 0, 0);
    for at in 0..kinds.len() {
        let count = match &kinds[at] {
            Kind::NativeDraw { .. } => 1,
            Kind::Draw { count: 0, .. } => continue,
            Kind::Draw { count, .. } => *count,
            _ => {
                head = None;
                continue;
            }
        };
        *kinds[at].query_mut() = Query { count, last: true };
        if let Some(first) = head
            && end == at
            && compatible(&kinds[first], &kinds[at], entries[first], entries[at])
        {
            let scope = match &kinds[at] {
                Kind::Draw { scope, .. } | Kind::NativeDraw { scope, .. } => *scope,
                _ => unreachable!(),
            };
            match &mut kinds[first] {
                Kind::Draw {
                    query,
                    scope: joined,
                    ..
                }
                | Kind::NativeDraw {
                    query,
                    scope: joined,
                    ..
                } => {
                    query.count += count;
                    joined.join(scope);
                }
                _ => unreachable!(),
            }
            kinds[last].query_mut().last = false;
            kinds[at].query_mut().count = 0;
        } else {
            head = Some(at);
        }
        last = at;
        end = at + count as usize;
    }
}

fn compatible(first: &Kind, next: &Kind, a: Entry<'_>, b: Entry<'_>) -> bool {
    let (counter, gate) = match first {
        Kind::Draw { counter, gate, .. } | Kind::NativeDraw { counter, gate, .. } => {
            (counter, gate)
        }
        _ => return false,
    };
    if !matches!(next,
        Kind::Draw { counter: next_counter, gate: next_gate, copy_gate: false, gate_flush: false, flush: false, .. }
        | Kind::NativeDraw { counter: next_counter, gate: next_gate, copy_gate: false, gate_flush: false, flush: false, .. }
        if counter == next_counter && gate == next_gate
    ) {
        return false;
    }
    let (Op::Launch(a), Op::Launch(b)) = (a.op, b.op) else {
        unreachable!()
    };
    let state = match first {
        Kind::Draw {
            fixed: Some(fixed), ..
        } => fixed.matches_proof(b),
        Kind::NativeDraw { fixed, .. } => fixed.compatible_query(b),
        _ => false,
    };
    state && !feedback(a, b) && !feedback(b, a)
}
