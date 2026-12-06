//! Ordinary indirect draws retain their original native commands in the same
//! physical tape. The driver reads fresh argument bytes at execution.
use super::{
    data::{self, Table},
    identity::Kind,
};
use crate::program::{
    dependencies,
    images::Images,
    outputs::{Cause, Pending},
    rendering::{Command, Cut, Rendering},
    stream::Entry,
};
use crate::{
    Error, commands::Op, context::Context, execute::DrawScope, generated::storage::Storage,
    samples::Recording,
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::Arc;

pub(super) fn record<'a>(
    ctx: &Arc<Context>,
    cmd: vk::CommandBuffer,
    entries: &[Entry<'a>],
    kind: &Kind,
    at: usize,
    predicate: &Storage,
    buffer_stages: P,
    outputs: &mut Pending,
    rendering: &mut Rendering<'a>,
    dependencies: &mut dependencies::Pending,
    images: &mut Images,
    samples: &mut Recording,
    sample_policy: crate::program::stream::SamplePolicy,
    buffers: &mut [u64; 4],
    published_reads: &mut u64,
    helper_wrote: &mut bool,
    tables: &mut Vec<Table>,
    compare_engine: &mut Option<Arc<crate::predicate::Engine>>,
) -> Result<(), Error> {
    let entry = entries[0];
    let Kind::NativeDraw {
        query,
        scope,
        gate,
        copy_gate,
        gate_flush,
        flush,
        ..
    } = kind
    else {
        unreachable!()
    };
    let Op::Launch(launch) = entry.op else {
        unreachable!()
    };
    if *flush || *gate_flush {
        outputs.flush_retained(
            ctx,
            cmd,
            rendering,
            buffers,
            if *gate_flush {
                Cause::Gate
            } else {
                Cause::Draw
            },
            None,
        )?;
        *helper_wrote = true;
    }
    dependencies.before(entry.op, ctx, cmd, rendering);
    if *copy_gate {
        rendering.end(ctx, cmd, Cut::Command(Command::GateCopy));
        let mirror = predicate.address + u64::from(gate.unwrap()) * 4;
        let (table, engine) =
            super::compares::copy_gate(ctx, cmd, entry.gate.unwrap(), at, mirror, buffer_stages)?;
        compare_engine.get_or_insert_with(|| engine.clone());
        tables.push(table);
        *helper_wrote = true;
    }
    if *helper_wrote {
        rendering.end(ctx, cmd, Cut::BufferDependency);
        let mut stages = scope.scope.stages;
        let mut access = scope.scope.access;
        if gate.is_some() {
            stages |= P::CONDITIONAL_RENDERING_EXT;
            access |= A::CONDITIONAL_RENDERING_READ_EXT;
        }
        data::memory(
            ctx,
            cmd,
            P::COMPUTE_SHADER | P::ALL_TRANSFER,
            A::MEMORY_WRITE,
            stages,
            access,
        );
        buffers[1] += 1;
        *helper_wrote = false;
    }
    let continued = query.prepare(ctx, cmd, entries, rendering, images, published_reads);
    let heap = launch.resident_heap_identity();
    let runs_rate_convert = launch
        .draw()
        .is_some_and(|d| d.rate.is_some() && !continued);
    let same_heap = !runs_rate_convert && rendering.same_heap(heap);
    let conditional = ash::ext::conditional_rendering::Device::new(&ctx.instance, &ctx.vk);
    let probe = launch.prepare_execution_probe(cmd);
    let stores = launch.attachment_stores();
    launch.encode(
        cmd,
        DrawScope::from_continued(continued),
        same_heap,
        Some(rendering.state_cache_mut()),
        None,
        probe.as_ref(),
        stores,
        None,
        || {
            if sample_policy != crate::program::stream::SamplePolicy::Skip {
                query.begin(
                    cmd,
                    launch,
                    samples,
                    sample_policy == crate::program::stream::SamplePolicy::Precise,
                )?;
            }
            if let Some(gate) = gate {
                unsafe {
                    (conditional.fp().cmd_begin_conditional_rendering_ext)(
                        cmd,
                        &vk::ConditionalRenderingBeginInfoEXT::default()
                            .buffer(predicate.handle)
                            .offset(u64::from(*gate) * 4),
                    );
                }
            }
            Ok(())
        },
    )?;
    if gate.is_some() {
        unsafe { (conditional.fp().cmd_end_conditional_rendering_ext)(cmd) };
    }
    if sample_policy != crate::program::stream::SamplePolicy::Skip {
        query.end(cmd, samples);
    }
    rendering.accept(launch, DrawScope::from_continued(continued), heap, stores);
    dependencies.record(entry.op);
    Ok(())
}
