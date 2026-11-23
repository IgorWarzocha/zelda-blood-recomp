//! Tape mirrors keep conditional addresses fixed while original operands change.
use super::{
    data::{self, Patch, Table},
    plan::{Input, Kind},
};
use crate::{Error, commands::Op, context::Context, predicate::Engine};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::Arc;

pub(super) fn plan(input: &mut Input<'_>) {
    for batch in super::super::compare_batch::Batch::plan(&input.entries) {
        for &at in &batch.rows {
            let Kind::Compare { anchor, .. } = &mut input.kinds[at] else {
                unreachable!()
            };
            *anchor = Some(batch.head);
        }
        input.precompares.push(batch);
    }
}

pub(super) fn record(
    ctx: &Arc<Context>,
    cmd: vk::CommandBuffer,
    input: &Input<'_>,
    entries: &[usize],
    predicate: u64,
    buffer_stages: P,
) -> Result<(Table, Arc<Engine>), Error> {
    let mut words = Vec::with_capacity(entries.len() * 8);
    let mut patches = Vec::with_capacity(entries.len());
    let mut engine = None;
    for &entry in entries {
        let (Kind::Compare { gate, .. }, Op::Compare(compare)) =
            (&input.kinds[entry], input.entries[entry].op)
        else {
            unreachable!()
        };
        engine.get_or_insert_with(|| compare.engine().clone());
        let mirror = predicate + u64::from(*gate) * 4;
        patches.push(Patch::Compare {
            entry,
            mirror,
            word: words.len(),
        });
        words.extend(compare.tape_words(mirror).unwrap());
    }
    let engine = engine.unwrap();
    let table = Table::new(ctx, &words, patches)?;
    data::memory(
        ctx,
        cmd,
        buffer_stages,
        A::MEMORY_WRITE,
        P::COMPUTE_SHADER,
        A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
    );
    engine.record_batch(cmd, table.address(), entries.len() as u32);
    data::memory(
        ctx,
        cmd,
        P::COMPUTE_SHADER,
        A::SHADER_STORAGE_WRITE,
        P::CONDITIONAL_RENDERING_EXT,
        A::CONDITIONAL_RENDERING_READ_EXT,
    );
    Ok((table, engine))
}
