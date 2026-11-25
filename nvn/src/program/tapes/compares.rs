//! Retained comparisons and private gate mirrors. Independent cohorts share
//! one dispatch; identity requalifies every move on changed inputs.
use super::super::{compare_batch::Batch, stream::Entry};
use super::{
    data::{self, Patch, Table},
    identity::Identity,
    plan::Kind,
};
use crate::{
    Error,
    commands::Op,
    context::Context,
    predicate::{Engine, Gate},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::Arc;

pub(super) fn record(
    ctx: &Arc<Context>,
    cmd: vk::CommandBuffer,
    input: &Identity,
    entries: &[Entry<'_>],
    batch: &Batch,
    predicate: u64,
    stages: P,
) -> Result<(Table, Arc<Engine>), Error> {
    let mut words = Vec::with_capacity(batch.rows.len() * 8);
    let mut patches = Vec::with_capacity(batch.rows.len());
    let mut engine = None;
    for &entry in &batch.rows {
        let (Kind::Compare { gate, .. }, Op::Compare(compare)) =
            (&input.kinds[entry], entries[entry].op)
        else {
            unreachable!()
        };
        engine.get_or_insert_with(|| compare.engine().clone());
        patches.push(Patch::Compare {
            entry,
            word: words.len() + 1,
        });
        words.extend(compare.table_words(predicate + u64::from(*gate) * 4));
    }
    let engine = engine.unwrap();
    let table = Table::capture(ctx, words, patches, None)?;
    helper_before(ctx, cmd, stages);
    engine.record_batch(cmd, table.address(), batch.rows.len() as u32);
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

pub(super) fn copy_gate<'a>(
    ctx: &Arc<Context>,
    cmd: vk::CommandBuffer,
    gate: &'a Gate,
    entry: usize,
    mirror: u64,
    stages: P,
) -> Result<(Table, &'a Arc<Engine>), Error> {
    let source = &gate.read().span;
    let table = Table::new(
        ctx,
        &[
            5,
            source.buffer.address + source.offset,
            mirror,
            0,
            0,
            0,
            0,
            0,
        ],
        vec![Patch::Gate { entry, word: 1 }],
    )?;
    helper_before(ctx, cmd, stages);
    let engine = gate.engine();
    engine.record_batch(cmd, table.address(), 1);
    Ok((table, engine))
}

pub(super) fn helper_before(ctx: &Context, cmd: vk::CommandBuffer, stages: P) {
    data::memory(
        ctx,
        cmd,
        stages,
        A::MEMORY_WRITE,
        P::COMPUTE_SHADER,
        A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
    );
}
