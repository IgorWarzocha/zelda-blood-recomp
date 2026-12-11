//! Discover and prepare the next part of a frozen command stream while the
//! queue thread encodes the preceding one. Only the queue owns Vulkan recording.
use super::super::{
    capture::Cmd,
    draw_args::{Command, Draw},
    prep_pool::{ChunkSubmitter, DrawPrepPool, DrawPrepTask, PreparedChunk},
    queue::Work,
};
use super::{
    BootFault, COLOR, ChunkOp, Cursor, DRAW_WINDOW, DeviceModes, ExecState, FastHashMap,
    GraphicsRead, GuestDevice, PrepBatchCtx, Queue, Report, SamplePolicy, SharedSpace, StepOutcome,
    apply_state_cmd, maybe_publish_prefix, record_prefix, resolve_binding,
    scan_next_sample_is_reset, source_may_write_global,
};
use std::{
    collections::VecDeque,
    sync::{Arc, mpsc},
};

// Keep short runs inline. After the first handoff, amortise publication across
// several worker jobs. These cuts never require a render-pass or batch break.
const FIRST: usize = 32;
const STEADY: usize = 96;

struct Walk<'a> {
    cursor: &'a mut Cursor,
    exec: &'a mut ExecState,
    work: &'a VecDeque<Work>,
    deferred: &'a FastHashMap<u64, u64>,
    samples: bool,
    ctx: Arc<PrepBatchCtx>,
    pool: &'a DrawPrepPool,
    remaining: usize,
}

#[derive(Default)]
struct Plan {
    ops: Vec<ChunkOp>,
    draws: usize,
    has_hoistable: bool,
    compare_cut: usize,
}

impl Plan {
    // Only actual consumers ask for comparisons. Independent reads share one
    // dispatch after the last possible source write or ordering command.
    fn compare(&mut self, item: nvn::Comparison) {
        // A query report is a write, but only to its own 16 bytes. Check
        // both physical source words, including aliases of the guest range.
        if self.ops[self.compare_cut..]
            .iter()
            .any(|op| matches!(op, ChunkOp::Report { dst, .. } if item.reads_from(dst)))
        {
            self.compare_cut = self.ops.len();
        }
        if let Some(ChunkOp::Compare(items)) = self.ops.get_mut(self.compare_cut) {
            items.push(item);
        } else {
            self.ops
                .insert(self.compare_cut, ChunkOp::Compare(vec![item]));
        }
    }

    fn ordered(&mut self, op: ChunkOp) {
        self.ops.push(op);
        self.compare_cut = self.ops.len();
    }
}

pub(super) struct Prefix {
    pub ops: Vec<ChunkOp>,
    pub prepared: PreparedChunk,
    pub has_hoistable: bool,
    pub fault: Option<BootFault>,
}

impl Walk<'_> {
    fn push_draw(
        &mut self,
        draw: Draw,
        submitter: &mut ChunkSubmitter<'_>,
        plan: &mut Plan,
    ) -> Result<bool, BootFault> {
        let gate = self.exec.ensure_gate(&self.ctx.prep, |item| {
            plan.compare(item);
            Ok(())
        })?;
        let sample_policy = if self.samples {
            let skip = *self
                .exec
                .next_sample_is_reset
                .get_or_insert_with(|| scan_next_sample_is_reset(self.cursor, self.work));
            if skip {
                SamplePolicy::Skip
            } else {
                SamplePolicy::Precise
            }
        } else {
            SamplePolicy::Skip
        };

        let indirect = matches!(
            draw.command,
            Command::Indirect { .. } | Command::MeshIndirect { .. }
        );
        plan.has_hoistable |= indirect;

        let mesh = draw.topology.is_none();
        let task_src = (mesh && self.exec.graphics.geometry_mode() == Some(1))
            .then(|| self.exec.sources[6].as_ref())
            .flatten()
            .cloned();
        let mesh_src = mesh
            .then(|| self.exec.sources[7].as_ref())
            .flatten()
            .cloned();
        let vert_src = (!mesh)
            .then(|| self.exec.sources[0].as_ref())
            .flatten()
            .cloned();
        let frag_src = self.exec.sources[1].clone();
        let initial = if task_src.is_some() { 6 } else { 7 };

        let alpha_flags = (self.exec.graphics.color().unwrap_or(COLOR) >> 12) & 15;
        let alpha_test = !matches!(alpha_flags, 0 | 8);
        let alpha_reference = self.exec.graphics.alpha_ref().unwrap_or_default().to_bits();
        let mut base_words = self.exec.pool_words(&self.ctx.prep)?;
        base_words.flags = alpha_flags;
        base_words.alpha_reference = alpha_reference;

        let writes_global = [&vert_src, &frag_src, &task_src, &mesh_src]
            .into_iter()
            .flatten()
            .any(|s| source_may_write_global(s));
        let scene_stop = self.ctx.scene_enabled
            && (frag_src
                .as_ref()
                .is_some_and(|s| self.ctx.shaders.has_scene_marker(s).unwrap_or(false))
                || vert_src
                    .as_ref()
                    .is_some_and(|s| s.scene_postprocess_stage().is_ok_and(|p| p.is_some())));

        let bindings = [
            vert_src.is_some().then(|| self.exec.bindings[0].clone()),
            frag_src.is_some().then(|| self.exec.bindings[1].clone()),
            task_src.is_some().then(|| self.exec.bindings[6].clone()),
            mesh_src.is_some().then(|| self.exec.bindings[7].clone()),
        ];
        let draw_idx = plan.draws;
        plan.draws += 1;
        submitter.push(DrawPrepTask {
            draw,
            graphics: self.exec.graphics.clone(),
            sources: [vert_src, frag_src, task_src, mesh_src],
            bindings,
            texture_pool: self.exec.texture_pool.clone(),
            base_words,
            alpha_test,
            initial,
            mesh,
        });
        plan.ops.push(ChunkOp::Draw {
            draw_idx,
            gate,
            sample_policy,
            indirect,
        });
        if writes_global {
            plan.compare_cut = plan.ops.len();
            self.exec.invalidate_gates_all();
        }
        Ok(scene_stop)
    }

    fn next_prefix(&mut self, first: Option<Draw>) -> Prefix {
        let limit = self
            .remaining
            .min(if first.is_some() { FIRST } else { STEADY });
        let mut submitter = self.pool.begin_chunk(self.ctx.clone());
        let mut prefix = Plan {
            ops: Vec::with_capacity(limit * 2),
            ..Plan::default()
        };
        // Deliver any discovery fault *behind* earlier draws, including
        // preparation faults not yet available when the walk stopped.
        let result = (|| -> Result<bool, BootFault> {
            if let Some(draw) = first
                && self.push_draw(draw, &mut submitter, &mut prefix)?
            {
                return Ok(false);
            }
            while prefix.draws < limit {
                let Some((list_ref, cmd)) = self.cursor.peek_ref() else {
                    break;
                };
                if let Some(rp_boundary) = apply_state_cmd(list_ref, cmd, self.exec, self.deferred)
                {
                    self.cursor.advance();
                    if rp_boundary {
                        prefix.ops.push(ChunkOp::MaybePublish);
                    }
                    continue;
                }
                match cmd {
                    Cmd::CallList(idx) => {
                        let called = list_ref.lists[idx as usize].clone();
                        self.cursor.advance();
                        self.cursor.push_call(called);
                    }
                    Cmd::Draw(draw) => {
                        self.cursor.advance();
                        if !draw.empty() && !self.exec.render_disabled {
                            if self.push_draw(draw, &mut submitter, &mut prefix)? {
                                return Ok(false);
                            }
                        }
                    }
                    Cmd::UploadUniform {
                        dst,
                        bytes_off,
                        len,
                    } => {
                        let list = (len != 0).then(|| list_ref.clone());
                        self.cursor.advance();
                        self.exec.invalidate_gates_range(dst, u64::from(len));
                        if let Some(list) = list {
                            prefix.has_hoistable = true;
                            prefix.ordered(ChunkOp::UploadUniform {
                                dst,
                                list,
                                bytes_off,
                                len,
                            });
                        }
                    }
                    Cmd::Barrier(barrier) if !barrier.global_scope() => {
                        self.cursor.advance();
                        if barrier.guest_bits().unwrap_or(0) & (0x08 | 0x20) != 0 {
                            self.exec.invalidate_gates_all();
                        }
                        prefix.ordered(ChunkOp::Barrier(barrier));
                    }
                    Cmd::CounterSamplesReset => {
                        self.cursor.advance();
                        self.exec.next_sample_is_reset = None;
                        prefix.ops.push(ChunkOp::SampleReset);
                    }
                    Cmd::CounterSamplesReport(addr) => {
                        self.cursor.advance();
                        self.exec.next_sample_is_reset = None;
                        self.exec.invalidate_gates_range(addr, 16);
                        if self.samples {
                            let dst = resolve_binding(
                                &mut self.exec.span_cache,
                                &self.ctx.prep,
                                addr,
                                16,
                            )?;
                            prefix.ops.push(ChunkOp::Report {
                                address: addr,
                                dst,
                                kind: Report::Samples,
                            });
                        }
                    }
                    Cmd::CounterTimestamp { address, top } => {
                        self.cursor.advance();
                        self.exec.invalidate_gates_range(address, 16);
                        let dst = resolve_binding(
                            &mut self.exec.span_cache,
                            &self.ctx.prep,
                            address,
                            16,
                        )?;
                        prefix.ops.push(ChunkOp::Report {
                            address,
                            dst,
                            kind: Report::Timestamp { top },
                        });
                    }
                    _ => break,
                }
            }

            Ok(prefix.draws == limit)
        })();
        self.remaining = if matches!(result, Ok(true)) {
            self.remaining - prefix.draws
        } else {
            0
        };
        let prepared = submitter.finish(
            &mut self.exec.templates,
            &mut self.exec.cached_vertex_layout,
            &mut self.exec.rates,
        );
        Prefix {
            ops: prefix.ops,
            prepared,
            has_hoistable: prefix.has_hoistable,
            fault: result.err(),
        }
    }
}

pub(super) fn execute_draw_chunk(
    first_draw: Draw,
    modes: DeviceModes,
    cursor: &mut Cursor,
    guest: &mut GuestDevice,
    queue: &mut Queue,
    deferred: &FastHashMap<u64, u64>,
    space: &SharedSpace,
) -> Result<Option<StepOutcome>, BootFault> {
    let prep = guest
        .device
        .preparation()
        .admit_mappings()
        .map_err(super::fault)?;
    let pool = guest.commands.prep_pool.clone();
    let mut walk = Walk {
        cursor,
        exec: &mut queue.exec,
        work: &queue.work,
        deferred,
        samples: queue.samples.is_some(),
        pool: &pool,
        remaining: DRAW_WINDOW,
        ctx: Arc::new(PrepBatchCtx {
            shaders: guest.shaders.clone(),
            render: guest.commands.render.clone(),
            prep: prep.clone(),
            read_owners: Arc::new(guest.resources.read_owners()?),
            modes,
            scene_enabled: guest.scene.is_some(),
        }),
    };
    let first = walk.next_prefix(Some(first_draw));
    let mut record = |prefix| {
        record_prefix(
            prefix,
            &prep,
            &mut queue.record,
            queue.samples.as_ref(),
            guest,
            space,
        )
    };
    let outcome = if walk.remaining == 0 {
        record(first)?
    } else {
        pool.discovery.in_place_scope(|scope| {
            // At most one draw window can be outstanding. The scope joins
            // before the cursor, queue or admitted mappings can change hands.
            let (tx, rx) = mpsc::channel();
            scope.spawn(move |_| {
                while walk.remaining != 0 {
                    let next = walk.next_prefix(None);
                    if tx.send(next).is_err() {
                        break;
                    }
                }
            });
            for prefix in std::iter::once(first).chain(rx) {
                if let Some(stop) = record(prefix)? {
                    return Ok(Some(stop));
                }
            }
            Ok::<_, BootFault>(None)
        })?
    };
    if outcome.is_none() {
        maybe_publish_prefix(guest, false)?;
    }
    Ok(outcome)
}
