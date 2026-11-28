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

pub(super) fn prepare_copies(
    ctx: &Arc<Context>,
    entries: &[Entry<'_>],
    input: &Identity,
) -> Result<Option<(Table, u64)>, Error> {
    let count = input
        .kinds
        .iter()
        .filter(|kind| matches!(kind, Kind::DynamicCopy { .. }))
        .count();
    if count == 0 {
        return Ok(None);
    }
    let mut words = Vec::with_capacity(count * 2);
    let mut patches = Vec::with_capacity(count);
    for (at, (entry, kind)) in entries.iter().zip(&input.kinds).enumerate() {
        if let Kind::DynamicCopy { .. } = kind {
            let Op::Copy { src, dst, .. } = entry.op else {
                unreachable!()
            };
            patches.push(Patch::Copy {
                entry: at,
                word: words.len(),
            });
            words.push(src.buffer.address + src.offset);
            words.push(dst.buffer.address + dst.offset);
        }
    }
    let table = Table::capture(ctx, words, patches, None)?;
    let address = table.address();
    Ok(Some((table, address)))
}

pub(super) fn record_transfer(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    op: &Op,
    buffer_stages: P,
    copies: &mut [u64; 5],
) {
    data::memory(
        ctx,
        cmd,
        buffer_stages,
        A::MEMORY_WRITE,
        P::ALL_TRANSFER,
        A::TRANSFER_READ | A::TRANSFER_WRITE,
    );
    match op {
        Op::Copy { src, dst, origin } => {
            let regions = [vk::BufferCopy::default()
                .src_offset(src.offset)
                .dst_offset(dst.offset)
                .size(src.len)];
            unsafe {
                ctx.vk
                    .cmd_copy_buffer(cmd, src.buffer.handle, dst.buffer.handle, &regions);
            }
            copies[origin.stat_index()] += 1;
        }
        Op::Fill { dst, word } => unsafe {
            ctx.vk
                .cmd_fill_buffer(cmd, dst.buffer.handle, dst.offset, dst.len, *word);
        },
        _ => unreachable!(),
    }
}

pub(super) fn record_copy(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    engine: &Engine,
    table_addr: u64,
    slot: &mut usize,
    len: u64,
    stages: P,
) {
    helper_before(ctx, cmd, stages | P::COMPUTE_SHADER);
    engine.record_copy_table(cmd, table_addr + (*slot as u64) * 16, (len / 4) as u32);
    *slot += 1;
}
