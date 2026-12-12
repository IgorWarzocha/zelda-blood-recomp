//! Direct occlusion queries and timestamp reports in guest order.
mod pages;

use super::{barriers::DirectBarriers, recorder::BatchRetained};
use crate::{
    Error, Samples,
    allocation::Span,
    context::Context,
    hazards::{Ranges, Scope},
    timestamp,
};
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
    // The exact write union also supplies the barrier ranges at flush.
    destinations: SmallVec<[(Arc<crate::allocation::Buffer>, Ranges); 2]>,
    // Build the final reports.comp rows at issue. Only multi-query lists
    // need a fixup once the end of the row array is known.
    table: Vec<u64>,
    pointers: Vec<u64>,
    fixups: SmallVec<[usize; 4]>,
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
        let index = self
            .destinations
            .iter()
            .position(|(buffer, _)| Arc::ptr_eq(buffer, &dst.buffer))
            .unwrap_or_else(|| {
                self.destinations
                    .push((dst.buffer.clone(), Ranges::default()));
                self.destinations.len() - 1
            });
        self.destinations[index]
            .1
            .insert(dst.offset, dst.offset + dst.len);
        dst.buffer.address + dst.offset
    }

    pub(crate) fn overlaps_span(&self, span: &Span) -> bool {
        self.destinations.iter().any(|(buffer, ranges)| {
            buffer.handle == span.buffer.handle
                && ranges.overlaps(span.offset, span.offset + span.len)
        })
    }

    pub(crate) fn should_flush_before_append(&self, extra_copies: usize) -> bool {
        self.table.len() >= MAX_PENDING_ROWS * ROW
            || self.pending_copies_count + extra_copies > MAX_PENDING_COPIES
            || self.pending_counters.len() >= 250
            || self.destinations.len() >= 250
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
            barriers.buffer_access(cmd, counter, Scope::new(P::CLEAR, A::TRANSFER_WRITE, true));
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
        let bytes = {
            let single = self.destinations.len() == 1;
            let mut coalesced_dsts: SmallVec<[Span; 8]> = SmallVec::new();
            for (buffer, ranges) in self.destinations.drain(..) {
                for (start, end) in ranges.into_iter() {
                    coalesced_dsts.push(Span {
                        buffer: buffer.clone(),
                        offset: start,
                        len: end - start,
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
            if single {
                coalesced_dsts.iter().map(|span| span.len).sum()
            } else {
                report_bytes(&coalesced_dsts)
            }
        };

        let words = self.table.len();
        let row_count = words / ROW;
        for fixup in self.fixups.drain(..) {
            self.table[fixup] += words as u64;
        }
        self.table.append(&mut self.pointers);
        let groups = append_cohort_directory(&mut self.table, row_count, bytes);

        let table_span = engine.report_data(&self.table)?;
        self.table.clear();
        engine.report_commands_address(
            cmd,
            table_span.buffer.address + table_span.offset,
            row_count as u32,
            groups,
        );
        self.report_buffers.push(table_span.buffer);
        Ok(true)
    }
}

// Samples owns a private allocation per counter. Reports are 16 bytes
// each: if their exact union is shorter, writes overlap and must stay in
// issue order. Distinct imported buffers can alias the same shared pages.
fn report_bytes(spans: &[Span]) -> u64 {
    let mut imported = Ranges::default();
    let mut bytes = 0;
    for span in spans {
        if span.buffer.memory.is_host_imported() {
            let base = span.buffer.raw_host.expect("imported pool is mapped") as u64;
            let start = base + span.offset;
            imported.insert(start, start + span.len);
        } else {
            bytes += span.len;
        }
    }
    bytes + imported.ranges().map(|r| r.end - r.start).sum::<u64>()
}

// Each reset starts an independent phase. A cut may leave reports of
// the old total before the first reset. Give those rows to the same
// invocation that publishes this counter's final phase: no other lane
// reads or writes the counter. Interleaved owners stay on the ordered path.
fn append_cohort_directory(words: &mut Vec<u64>, count: usize, bytes: u64) -> u32 {
    if bytes < 32 {
        return 1;
    }
    let rows = words[..count * ROW].chunks_exact(ROW);
    let mut prefix = 0;
    let mut carried = None;
    for step in rows.clone().take_while(|step| step[0] != 0) {
        if step[0] == 3 && *carried.get_or_insert(step[1]) != step[1] {
            return 1;
        }
        prefix += 1;
    }
    if carried.is_none() {
        prefix = 0;
    }

    let mut starts: SmallVec<[usize; 16]> = SmallVec::with_capacity(count);
    let mut last: SmallVec<[(u64, usize); 2]> = SmallVec::new();
    let mut active = None;
    let mut reports = prefix;
    for (row, step) in rows.enumerate().skip(prefix) {
        let counter = step[1];
        match step[0] {
            0 => {
                active = Some(counter);
                let lane = starts.len();
                starts.push(row);
                match last.iter_mut().find(|(address, _)| *address == counter) {
                    Some((_, phase)) => *phase = lane,
                    None => last.push((counter, lane)),
                }
            }
            2 => {
                if active.is_none() {
                    starts.push(row);
                }
                reports += 1;
            }
            3 if active == Some(counter) => reports += 1,
            _ => return 1,
        }
    }
    let lanes = starts.len();
    if lanes < 2 || bytes != reports as u64 * 16 {
        return 1;
    }
    if let Some(address) = carried
        && !last.iter().any(|&(counter, _)| counter == address)
    {
        return 1;
    }

    // Each u64: first:16, end:16, publish:1, leading row count:31.
    let directory = words.len();
    for (lane, &first) in starts.iter().enumerate() {
        let end = starts.get(lane + 1).copied().unwrap_or(count);
        words.push(first as u64 | (end as u64) << 16);
    }
    for (counter, lane) in last {
        words[directory + lane] |= 1 << 32;
        if carried == Some(counter) {
            words[directory + lane] |= (prefix as u64) << 33;
        }
    }
    words[7] = directory as u64 | (lanes as u64) << 32;
    (lanes as u32).div_ceil(32)
}
