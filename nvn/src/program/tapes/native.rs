//! Ordinary indirect draws retain their original native commands in the same
//! physical tape. The driver reads fresh argument bytes at execution.
use super::{
    data::{self, Table},
    plan::Kind,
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
    buffers: &mut [u64; 4],
    published_reads: &mut u64,
    helper_wrote: &mut bool,
    tables: &mut Vec<Table>,
    compare_engine: &mut Option<Arc<crate::predicate::Engine>>,
) -> Result<(), Error> {
    let entry = entries[0];
    let Kind::NativeDraw {
        count,
        last,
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
        let (table, engine) = super::compares::copy_gate(
            ctx,
            cmd,
            entry.gate.unwrap(),
            at,
            mirror,
            buffer_stages,
        )?;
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
    let mut continued = true;
    if *count != 0 {
        let group = entries[..*count as usize].iter().map(|entry| {
            let Op::Launch(launch) = entry.op else {
                unreachable!()
            };
            launch.as_ref()
        });
        let continuation = group
            .clone()
            .try_for_each(|launch| rendering.continuation(launch, images));
        continued = continuation.is_ok();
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
    }
    let heap = launch.resident_heap_identity();
    let conditional = ash::ext::conditional_rendering::Device::new(&ctx.instance, &ctx.vk);
    launch.encode(
        cmd,
        DrawScope::from_continued(continued),
        continued && rendering.same_heap(heap),
        rendering.prior_draw(),
        None,
        || {
            if *count != 0 {
                samples.begin_draw(cmd, launch.samples.as_ref())?;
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
    if *last {
        samples.end_draw(cmd);
    }
    rendering.accept(launch, DrawScope::from_continued(continued), heap);
    dependencies.record(entry.op);
    Ok(())
}

/// Queries count the same compatible adjacent draws regardless of which
/// native encoding consumes them. Ordinary indirect does not undo batching.
pub(super) fn group_queries(kinds: &mut [Kind], entries: &[Entry<'_>]) {
    let mut head = 0;
    for at in 1..kinds.len() {
        let compatible = match (&kinds[head], &kinds[at]) {
            (
                Kind::NativeDraw {
                    fixed,
                    count,
                    counter,
                    gate,
                    ..
                },
                Kind::NativeDraw {
                    counter: next_counter,
                    gate: next_gate,
                    copy_gate: false,
                    gate_flush: false,
                    flush: false,
                    ..
                },
            ) if head + *count as usize == at && counter == next_counter && gate == next_gate => {
                let (Op::Launch(a), Op::Launch(b)) = (entries[head].op, entries[at].op) else {
                    unreachable!()
                };
                fixed.compatible_query(b)
                    && !super::regions::feedback(a, b)
                    && !super::regions::feedback(b, a)
            }
            _ => false,
        };
        if compatible {
            let Op::Launch(launch) = entries[at].op else {
                unreachable!()
            };
            let Kind::NativeDraw { count, scope, .. } = &mut kinds[head] else {
                unreachable!()
            };
            *count += 1;
            scope.join(launch.buffer_scope());
            let Kind::NativeDraw { last, .. } = &mut kinds[at - 1] else {
                unreachable!()
            };
            *last = false;
            let Kind::NativeDraw { count, .. } = &mut kinds[at] else {
                unreachable!()
            };
            *count = 0;
        } else {
            head = at;
        }
    }
}
