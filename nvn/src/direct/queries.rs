//! Direct occlusion queries and timestamp reports in guest order.
mod pages;

use super::{barriers::DirectBarriers, recorder::BatchRetained};
use crate::{Error, Samples, allocation::Span, context::Context, hazards::Scope, timestamp};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
pub(crate) use pages::Page;
use pages::{Pins, Pools};
use smallvec::SmallVec;
use std::sync::Arc;

struct CopyRun {
    pool: vk::QueryPool,
    first: u32,
    count: u32,
    buffer: vk::Buffer,
    offset: u64,
}

#[derive(Default)]
struct QueryCopies(SmallVec<[CopyRun; 4]>);

impl QueryCopies {
    // Interleaved timestamp and occlusion streams can each coalesce in issue order.
    fn push(&mut self, page: &Page, index: u32) -> u64 {
        let offset = u64::from(index) * 8;
        if let Some(run) = self.0.last_mut()
            && run.pool == page.pool
            && run.first + run.count == index
        {
            run.count += 1;
        } else {
            self.0.push(CopyRun {
                pool: page.pool,
                first: index,
                count: 1,
                buffer: page.raw.handle,
                offset,
            });
        }
        page.raw.address + offset
    }
}

const ROW: usize = 8;
const MAX_PENDING_ROWS: usize = 1024;
const MAX_PENDING_COPIES: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SamplePolicy {
    Skip,
    Binary,
    Precise,
}

struct Query {
    page: usize,
    slot: u32,
}

struct ActiveQuery {
    owner: usize,
    query: Query,
    precise: bool,
}

type Pending = SmallVec<[Query; 1]>;

#[derive(Default)]
pub(crate) struct DirectQueries {
    pools: Pools,
    pins: Pins,
    active: Option<ActiveQuery>,
    // These counters can outlive any number of batch boundaries.
    pending: SmallVec<[(Samples, Pending); 1]>,
    samples: QueryCopies,
    ticks: QueryCopies,
    report_buffers: Vec<Arc<crate::allocation::Buffer>>,
    pending_counters: SmallVec<[Span; 2]>,
    pending_dst_buffers: SmallVec<[Arc<crate::allocation::Buffer>; 4]>,
    // Build the final reports.comp rows at issue. Only multi-query lists
    // need a fixup once the end of the row array is known.
    table: Vec<u64>,
    pointers: Vec<u64>,
    fixups: SmallVec<[usize; 4]>,
    pending_dst_ranges: Vec<(u8, u64)>,
    pending_dst_bounds: SmallVec<[(u64, u64); 4]>,
    pending_copies_count: usize,
    pending_engine: Option<Arc<timestamp::Engine>>,
    epoch: Option<Span>,
}

impl DirectQueries {
    pub(crate) fn finish_batch(&mut self, batch: &mut BatchRetained) -> Option<Span> {
        debug_assert!(self.active.is_none() && self.table.is_empty());
        debug_assert!(batch.query_pages.is_empty());
        std::mem::swap(&mut batch.query_pages, &mut self.pins.0);
        // Slots are local indices, not owners. Carry only unresolved ones
        // across the cut, pinning their original pages in the new batch
        // before the issuing submission can retire.
        self.pending.retain(|(_, list)| !list.is_empty());
        for (_, list) in &mut self.pending {
            for query in list {
                query.page = self.pins.retain(&batch.query_pages[query.page]);
            }
        }
        batch.buffers.append(&mut self.report_buffers);
        self.epoch.take()
    }

    pub(crate) fn has_pending_reports(&self) -> bool {
        !self.table.is_empty()
    }

    fn take_pending(&mut self, samples: &Samples) -> Pending {
        self.pending
            .iter_mut()
            .find(|(s, _)| s.same(samples))
            .map(|(_, list)| std::mem::take(list))
            .unwrap_or_default()
    }

    fn record_pending_dst(&mut self, dst: &Span) -> u64 {
        let index = self.intern_dst_buffer(&dst.buffer);
        let lo = dst.offset;
        let hi = lo + 16;
        if let Some((start, end)) = self.pending_dst_bounds.get_mut(usize::from(index)) {
            *start = (*start).min(lo);
            *end = (*end).max(hi);
        } else {
            self.pending_dst_bounds.push((lo, hi));
        }
        self.pending_dst_ranges.push((index, lo));
        dst.buffer.address + dst.offset
    }

    pub(crate) fn overlaps_span(&self, span: &Span) -> bool {
        let end = span.offset + span.len;
        self.pending_dst_buffers.iter().enumerate().any(|(i, buf)| {
            if buf.handle != span.buffer.handle {
                return false;
            }
            let (lo, hi) = self.pending_dst_bounds[i];
            if span.offset >= hi || end <= lo {
                return false;
            }
            // The bounds reject unrelated reads without sorting. Exact
            // overlap is still required for holes between destinations.
            self.pending_dst_ranges.iter().rev().any(|&(index, start)| {
                usize::from(index) == i && start < end && span.offset < start + 16
            })
        })
    }

    pub(crate) fn should_flush_before_append(&self, extra_copies: usize) -> bool {
        self.table.len() >= MAX_PENDING_ROWS * ROW
            || self.pending_copies_count + extra_copies > MAX_PENDING_COPIES
            || self.pending_counters.len() >= 250
            || self.pending_dst_buffers.len() >= 250
    }

    pub(crate) fn pending_sample_count(&self, samples: &Samples) -> usize {
        self.pending
            .iter()
            .find(|(s, _)| s.same(samples))
            .map_or(0, |(_, qs)| qs.len())
            + usize::from(
                self.active
                    .as_ref()
                    .is_some_and(|a| self.pending[a.owner].0.same(samples)),
            )
    }

    pub(crate) fn needs_sample_page(&self) -> bool {
        self.pools.samples.full()
    }

    pub(crate) fn needs_tick_page(&self) -> bool {
        self.pools.ticks.full()
    }

    pub(crate) fn open_sample_page(
        &mut self,
        ctx: &Arc<Context>,
        cmd: vk::CommandBuffer,
    ) -> Result<(), Error> {
        self.pools.samples.rotate(ctx, cmd)
    }

    pub(crate) fn begin_draw(
        &mut self,
        cmd: vk::CommandBuffer,
        samples: Option<&Samples>,
        policy: SamplePolicy,
    ) {
        let Some(owner) = samples.filter(|_| policy != SamplePolicy::Skip) else {
            self.close_active(cmd);
            return;
        };
        let precise = policy == SamplePolicy::Precise;
        if let Some(active) = &self.active {
            if self.pending[active.owner].0.same(owner) && active.precise == precise {
                return;
            }
            self.close_active(cmd);
        }
        let owner = self
            .pending
            .iter()
            .position(|(s, _)| s.same(owner))
            .unwrap_or_else(|| {
                let index = self.pending.len();
                self.pending.push((owner.clone(), Pending::new()));
                index
            });
        let (page, pin, slot) = self.pools.samples.take(&mut self.pins);
        let flags = if precise {
            vk::QueryControlFlags::PRECISE
        } else {
            vk::QueryControlFlags::empty()
        };
        unsafe { page.raw.ctx.vk.cmd_begin_query(cmd, page.pool, slot, flags) };
        self.active = Some(ActiveQuery {
            owner,
            query: Query { page: pin, slot },
            precise,
        });
    }

    pub(crate) fn close_active(&mut self, cmd: vk::CommandBuffer) {
        let Some(ActiveQuery { owner, query, .. }) = self.active.take() else {
            return;
        };
        let page = &self.pins.0[query.page];
        unsafe { page.raw.ctx.vk.cmd_end_query(cmd, page.pool, query.slot) };
        self.pending[owner].1.push(query);
    }

    fn counter(&mut self, samples: &Samples) -> u64 {
        let counter = samples.words();
        if !self
            .pending_counters
            .iter()
            .any(|c| Arc::ptr_eq(&c.buffer, &counter.buffer) && c.offset == counter.offset)
        {
            self.pending_counters.push(counter.clone());
        }
        counter.buffer.address + counter.offset
    }

    fn intern_dst_buffer(&mut self, buf: &Arc<crate::allocation::Buffer>) -> u8 {
        if let Some(idx) = self
            .pending_dst_buffers
            .iter()
            .position(|b| Arc::ptr_eq(b, buf))
        {
            return idx as u8;
        }
        let idx = self.pending_dst_buffers.len();
        debug_assert!(idx < usize::from(u8::MAX));
        self.pending_dst_buffers.push(buf.clone());
        idx as u8
    }

    fn alloc_timestamp(
        &mut self,
        ctx: &Arc<Context>,
        cmd: vk::CommandBuffer,
        engine: &Arc<timestamp::Engine>,
        top: bool,
    ) -> Result<(u64, u64), Error> {
        if self.epoch.is_none() {
            self.epoch = Some(engine.reserve_epoch()?);
        }
        let epoch = self.epoch.as_ref().unwrap();
        if self.pools.ticks.full() {
            self.pools.ticks.rotate(ctx, cmd)?;
        }
        let (page, _, slot) = self.pools.ticks.take(&mut self.pins);
        let stage = if top {
            P::TOP_OF_PIPE
        } else {
            P::BOTTOM_OF_PIPE
        };
        unsafe { ctx.vk.cmd_write_timestamp2(cmd, stage, page.pool, slot) };
        self.pending_copies_count += 1;
        Ok((
            epoch.buffer.address + epoch.offset,
            self.ticks.push(page, slot),
        ))
    }

    pub(crate) fn queue_sample_reset(&mut self, cmd: vk::CommandBuffer, samples: &Samples) {
        self.close_active(cmd);
        self.take_pending(samples);
        self.pending_engine
            .get_or_insert_with(|| samples.engine().clone());
        let counter = self.counter(samples);
        self.table
            .extend_from_slice(&[0, counter, 0, 0, 0, 0, 0, 0]);
    }

    pub(crate) fn queue_sample_report(
        &mut self,
        ctx: &Arc<Context>,
        cmd: vk::CommandBuffer,
        samples: &Samples,
        dst: &Span,
    ) -> Result<(), Error> {
        self.close_active(cmd);
        let engine = samples.engine();
        let (epoch, tick) = if ctx.timestamps.is_some() {
            self.alloc_timestamp(ctx, cmd, engine, false)?
        } else {
            (0, 0)
        };
        self.pending_engine.get_or_insert_with(|| engine.clone());
        let queries = self.take_pending(samples);
        self.pending_copies_count += queries.len();
        let counter = self.counter(samples);
        let dst = self.record_pending_dst(dst);
        let count = queries.len();
        let mut source = 0;
        if count > 1 {
            self.fixups.push(self.table.len() + 5);
            source = self.pointers.len() as u64;
        }
        for query in queries {
            let address = self.samples.push(&self.pins.0[query.page], query.slot);
            if count > 1 {
                self.pointers.push(address);
            } else {
                source = address;
            }
        }
        self.table
            .extend_from_slice(&[3, counter, dst, epoch, tick, source, count as u64, 0]);
        Ok(())
    }

    pub(crate) fn queue_timestamp_report(
        &mut self,
        ctx: &Arc<Context>,
        cmd: vk::CommandBuffer,
        engine: &Arc<timestamp::Engine>,
        dst: &Span,
        top: bool,
    ) -> Result<(), Error> {
        self.close_active(cmd);
        let (epoch, tick) = self.alloc_timestamp(ctx, cmd, engine, top)?;
        self.pending_engine.get_or_insert_with(|| engine.clone());
        let dst = self.record_pending_dst(dst);
        self.table
            .extend_from_slice(&[2, 0, dst, epoch, tick, 0, 0, 0]);
        Ok(())
    }

    /// Flush all queued resets, occlusion reports, and timestamp reports in one batched
    /// `vkCmdCopyQueryPoolResults` pass + one `reports.comp` dispatch. Must be called
    /// outside an active render pass. Returns `true` when compute shader state was bound.
    pub(crate) fn flush_pending(
        &mut self,
        ctx: &Arc<Context>,
        cmd: vk::CommandBuffer,
        barriers: &mut DirectBarriers,
    ) -> Result<bool, Error> {
        if self.table.is_empty() {
            return Ok(false);
        }
        let counters = std::mem::take(&mut self.pending_counters);
        let dst_buffers = std::mem::take(&mut self.pending_dst_buffers);
        self.pending_dst_bounds.clear();
        self.pending_copies_count = 0;
        let engine = self
            .pending_engine
            .take()
            .ok_or(Error::Invalid("missing report engine"))?;
        self.report_buffers
            .extend(counters.iter().map(|c| c.buffer.clone()));

        // Isolated reset has no report and needs no compute dispatch.
        if self.table.len() == ROW && self.table[0] == 0 {
            let counter = &counters[0];
            self.table.clear();
            barriers.buffer_access(
                cmd,
                counter,
                Scope::new(P::CLEAR, A::TRANSFER_WRITE, true),
                true,
            );
            unsafe {
                ctx.vk
                    .cmd_fill_buffer(cmd, counter.buffer.handle, counter.offset, counter.len, 0);
            }
            return Ok(false);
        }

        let samples = &mut self.samples;
        let ticks = &mut self.ticks;
        if !samples.0.is_empty() || !ticks.0.is_empty() {
            // Each query has a disjoint private resolve word and stays
            // live through physical completion. A later copy cannot overwrite
            // an earlier dispatch's inputs. Guest destinations and counters
            // are ordered separately below.
            let mut copy_barriers: SmallVec<[vk::BufferMemoryBarrier2<'static>; 8]> =
                SmallVec::with_capacity(samples.0.len() + ticks.0.len());
            for run in samples.0.iter().chain(&ticks.0) {
                // WAIT covers only the named queries, not a different pool or run.
                unsafe {
                    ctx.vk.cmd_copy_query_pool_results(
                        cmd,
                        run.pool,
                        run.first,
                        run.count,
                        run.buffer,
                        run.offset,
                        8,
                        vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
                    );
                }
                copy_barriers.push(
                    vk::BufferMemoryBarrier2::default()
                        .buffer(run.buffer)
                        .offset(run.offset)
                        .size(u64::from(run.count) * 8)
                        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .src_stage_mask(P::COPY)
                        .src_access_mask(A::TRANSFER_WRITE)
                        .dst_stage_mask(P::COMPUTE_SHADER)
                        .dst_access_mask(A::SHADER_STORAGE_READ),
                );
            }
            unsafe {
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&copy_barriers),
                );
            }
        }

        samples.0.clear();
        ticks.0.clear();

        // Synchronize deduplicated counters & coalesced guest destination spans in one barrier batch.
        {
            let mut coalesced_dsts: SmallVec<[Span; 8]> = SmallVec::new();
            self.pending_dst_ranges.sort_unstable();
            for (index, s) in self.pending_dst_ranges.drain(..) {
                let e = s + 16;
                let buf = &dst_buffers[usize::from(index)];
                if let Some(last) = coalesced_dsts.last_mut()
                    && last.buffer.handle == buf.handle
                    && s <= last.offset + last.len
                {
                    let end = (last.offset + last.len).max(e);
                    last.len = end - last.offset;
                } else {
                    coalesced_dsts.push(Span {
                        buffer: buf.clone(),
                        offset: s,
                        len: e - s,
                    });
                }
            }
            barriers.buffer_batch(cmd, |add| {
                let counter_scope = Scope::new(
                    P::COMPUTE_SHADER,
                    A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                    true,
                );
                for counter in &counters {
                    add(counter, counter_scope);
                }
                let dst_scope = Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true);
                for dst in &coalesced_dsts {
                    add(dst, dst_scope);
                }
            });
        }

        let words = self.table.len();
        let row_count = words / ROW;
        for fixup in self.fixups.drain(..) {
            self.table[fixup] += words as u64;
        }
        self.table.append(&mut self.pointers);
        append_cohort_directory(&mut self.table, row_count);

        let table_span = engine.report_data(&self.table)?;
        self.table.clear();
        engine.report_commands_address(
            cmd,
            table_span.buffer.address + table_span.offset,
            row_count as u32,
        );
        self.report_buffers.push(table_span.buffer);
        Ok(true)
    }
}

/// Append a 32-lane parallel cohort directory at `words[7]` when all phases
/// start from a counter reset (or contain only timestamps) and all counter and
/// destination spans are mutually disjoint.
fn append_cohort_directory(words: &mut Vec<u64>, count: usize) {
    const DIRECTORY: usize = 7;
    if count < 2 {
        return;
    }
    let mut phases: SmallVec<[(usize, u64); 16]> = SmallVec::new();
    let mut report_words: SmallVec<[usize; 64]> = SmallVec::new();
    let mut last: SmallVec<[(u64, usize); 8]> = SmallVec::new();
    for (row, step) in words[..count * ROW].chunks_exact(ROW).enumerate() {
        let counter = step[1];
        match step[0] {
            0 => {
                phases.push((row, counter));
                match last.iter_mut().find(|(address, _)| *address == counter) {
                    Some((_, phase)) => *phase = phases.len() - 1,
                    None => last.push((counter, phases.len() - 1)),
                }
            }
            2 => {
                if phases.last().is_none_or(|&(_, owner)| owner == 0) {
                    phases.push((row, 0));
                }
            }
            1 | 3 if phases.last().is_some_and(|&(_, owner)| owner == counter) => {}
            _ => return,
        }
        if step[2] != 0 {
            report_words.push(row * ROW + 2);
        }
    }
    if phases.len() < 2 || report_words.len() < 2 {
        return;
    }
    let mut ranges: Vec<(u64, u64)> = Vec::with_capacity(last.len() + report_words.len());
    for &(address, _) in &last {
        ranges.push((address, address + 8));
    }
    for &word in &report_words {
        let address = words[word];
        ranges.push((address, address + 16));
    }
    ranges.sort_unstable();
    if !ranges.windows(2).all(|pair| pair[0].1 <= pair[1].0) {
        return;
    }
    let directory = words.len();
    let lanes = phases.len();
    let mut publish: SmallVec<[bool; 16]> = smallvec::smallvec![false; lanes];
    for &(_, phase) in &last {
        publish[phase] = true;
    }
    for (lane, &(first, _)) in phases.iter().enumerate() {
        let end = phases.get(lane + 1).map_or(count, |&(row, _)| row);
        words.push(first as u64 | (end as u64) << 16 | u64::from(publish[lane]) << 32);
    }
    words[DIRECTORY] = directory as u64 | (lanes as u64) << 32;
}
