//! Prepare private predicate words before a render instance when the original
//! compare has no intervening producer or consumer. The pending-output plan
//! already names true compare/report overlaps, so no query availability
//! assumption enters this schedule.
use super::{
    data::{self, Patch, Table},
    plan::{Input, Kind},
};
use crate::{Error, commands::Op, context::Context, hazards::Ranges, timestamp::Engine};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

const MAX_ROWS: usize = 256;

pub(super) fn plan(input: &mut Input<'_>) {
    let mut result_readers = input
        .entries
        .iter()
        .filter_map(|entry| {
            let Op::Compare(compare) = entry.op else {
                return None;
            };
            Some((compare.result().buffer.handle, Ranges::default()))
        })
        .collect::<HashMap<_, _>>();
    if result_readers.is_empty() {
        return;
    }
    // These tapes admit only read-only draw buffer effects. If a draw reads
    // an original result as ordinary data, retain that compare. A preamble
    // publishes to the conditional stage, not to general shader consumers.
    for draw in &input.draws {
        let Op::Launch(launch) = input.entries[draw.at].op else {
            unreachable!()
        };
        for use_ in launch.buffer_uses() {
            let span = &use_.span;
            if let Some(reads) = result_readers.get_mut(&span.buffer.handle) {
                reads.insert(span.offset, span.offset + span.len);
            }
        }
    }
    let mut first_draw = None;
    let mut earlier_gates = HashSet::new();
    for at in 0..input.kinds.len() {
        match input.kinds[at] {
            Kind::Draw {
                gate,
                copy_gate,
                gate_flush,
                flush,
                ..
            } => {
                if copy_gate || gate_flush || flush {
                    first_draw = Some(at);
                    earlier_gates.clear();
                } else {
                    first_draw.get_or_insert(at);
                }
                if let Some(gate) = gate {
                    earlier_gates.insert(gate);
                }
            }
            Kind::Timestamp(_) | Kind::Report(_) | Kind::Boundary(_) => {}
            Kind::Compare {
                gate, flush: false, ..
            } => {
                let Some(head) = first_draw else { continue };
                // No point preparing a trailing condition before rendering.
                // The immediately following draw must actually use this gate.
                let next = matches!(input.kinds.get(at + 1), Some(Kind::Draw {
                    gate: Some(next), copy_gate: false, flush: false, gate_flush: false, ..
                }) if *next == gate);
                let Op::Compare(compare) = input.entries[at].op else {
                    unreachable!()
                };
                let result = compare.result();
                if !next
                    || at - head >= MAX_ROWS
                    || earlier_gates.contains(&gate)
                    || result_readers[&result.buffer.handle]
                        .overlaps(result.offset, result.offset + result.len)
                {
                    first_draw = None;
                    earlier_gates.clear();
                    continue;
                }
                if let Kind::Compare { anchor, .. } = &mut input.kinds[at] {
                    *anchor = Some(head);
                }
                if let Some((previous, entries)) = input.precompares.last_mut()
                    && *previous == head
                {
                    entries.push(at);
                } else {
                    input.precompares.push((head, vec![at]));
                }
            }
            // Includes unmatched comparisons, buffer/image aliases and every
            // barrier. A later group cannot move across any of those.
            _ => {
                first_draw = None;
                earlier_gates.clear();
            }
        }
    }
}

pub(super) fn record(
    ctx: &Arc<Context>,
    engine: &Engine,
    cmd: vk::CommandBuffer,
    input: &Input<'_>,
    entries: &[usize],
    predicate: u64,
    buffer_stages: P,
) -> Result<Table, Error> {
    let mut words = Vec::with_capacity(entries.len() * 8);
    let mut patches = Vec::with_capacity(entries.len());
    for &entry in entries {
        let (Kind::Compare { gate, .. }, Op::Compare(compare)) =
            (&input.kinds[entry], input.entries[entry].op)
        else {
            unreachable!()
        };
        let mirror = predicate + u64::from(*gate) * 4;
        patches.push(Patch::Compare {
            entry,
            mirror,
            word: words.len(),
        });
        words.extend(compare.tape_words(mirror).unwrap());
    }
    let table = Table::new(ctx, &words, patches)?;
    data::memory(
        ctx,
        cmd,
        buffer_stages,
        A::MEMORY_WRITE,
        P::COMPUTE_SHADER,
        A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
    );
    engine.report_commands_address(cmd, table.address(), entries.len() as u32);
    data::memory(
        ctx,
        cmd,
        P::COMPUTE_SHADER,
        A::SHADER_STORAGE_WRITE,
        P::CONDITIONAL_RENDERING_EXT,
        A::CONDITIONAL_RENDERING_READ_EXT,
    );
    Ok(table)
}
