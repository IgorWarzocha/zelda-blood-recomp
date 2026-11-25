//! One retained dispatch for an independent cohort, with original result words
//! and tape-local mirrors. Identity requalifies every move on changed inputs.
use super::{data::{self, Patch, Table}, identity::Identity, plan::Kind};
use super::super::{compare_batch::Batch, stream::Entry};
use crate::{Error, commands::Op, context::Context, predicate::Engine};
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
        else { unreachable!() };
        engine.get_or_insert_with(|| compare.engine().clone());
        patches.push(Patch::Compare { entry, word: words.len() + 1 });
        words.extend(compare.table_words(predicate + u64::from(*gate) * 4));
    }
    let engine = engine.unwrap();
    let table = Table::capture(ctx, words, patches, None)?;
    data::memory(ctx, cmd, stages, A::MEMORY_WRITE, P::COMPUTE_SHADER,
        A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE);
    engine.record_batch(cmd, table.address(), batch.rows.len() as u32);
    data::memory(ctx, cmd, P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE,
        P::CONDITIONAL_RENDERING_EXT, A::CONDITIONAL_RENDERING_READ_EXT);
    Ok((table, engine))
}
