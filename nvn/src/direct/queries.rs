//! Direct occlusion queries and timestamp reporting for single-pass recording.
use super::barriers::DirectBarriers;
use crate::{
    Error, PhysicalSlice, Samples, allocation::Span, context::Context, hazards::Scope,
    samples::query::Query, timestamp,
};
use ash::vk::{self, AccessFlags2 as A, Handle, PipelineStageFlags2 as P};
use smallvec::SmallVec;
use std::{
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
    sync::Arc,
};

#[derive(Default)]
struct FastKeyHasher(u64);

impl Hasher for FastKeyHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks_exact(8) {
            let v = u64::from_ne_bytes(chunk.try_into().unwrap());
            self.0 = (self.0 ^ v).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = i.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.0 = (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastKeyHasher>>;

const TS_SLAB_SLOTS: u32 = 256;
const MAX_PENDING_ROWS: usize = 1024;
const MAX_PENDING_COPIES: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SamplePolicy {
    Skip,
    Binary,
    Precise,
}

pub(crate) struct ActiveQuery {
    pub owner_id: usize,
    pub query: Query,
    pub precise: bool,
}

struct PendingRow {
    kind: u64,
    counter_idx: u8,
    dst_buf_idx: u8,
    dst_offset: u64,
    dst_len: u64,
    epoch_bda: u64,
    tick_copy: Option<(vk::QueryPool, u32, vk::Buffer, u64, u64)>,
    queries: SmallVec<[Query; 2]>,
}

#[derive(Default)]
pub(crate) struct DirectQueries {
    active: Option<ActiveQuery>,
    pending_single: Option<(usize, SmallVec<[Query; 2]>)>,
    pending_extra: FastMap<usize, SmallVec<[Query; 2]>>,
    pub(crate) consumed_queries: Vec<Query>,
    active_ts_slab: Option<(timestamp::Batch, u32)>,
    query_cache: Option<(usize, Vec<Query>)>,
    pub(crate) timestamp_batches: Vec<timestamp::Batch>,
    pub(crate) report_tables: Vec<Arc<crate::allocation::Buffer>>,
    pending_counters: SmallVec<[Span; 2]>,
    pending_dst_buffers: SmallVec<[Arc<crate::allocation::Buffer>; 4]>,
    pending_rows: Vec<PendingRow>,
    pending_dst_ranges: Vec<(vk::Buffer, u64, u64)>,
    pending_dst_bounds: SmallVec<[(vk::Buffer, u64, u64); 4]>,
    pending_copies_count: usize,
    pending_engine: Option<Arc<timestamp::Engine>>,
    has_timestamps_in_batch: bool,
    sum_compute_ran: bool,
}

impl DirectQueries {
    pub(crate) fn reset_batch(&mut self) {
        debug_assert!(self.active.is_none());
        debug_assert!(self.pending_rows.is_empty());
        if let Some((slab, _)) = self.active_ts_slab.take() {
            self.timestamp_batches.push(slab);
        }
        self.consumed_queries.clear();
        self.timestamp_batches.clear();
        self.report_tables.clear();
        self.pending_counters.clear();
        self.pending_dst_buffers.clear();
        self.pending_rows.clear();
        self.pending_dst_ranges.clear();
        self.pending_dst_bounds.clear();
        self.pending_copies_count = 0;
        self.pending_engine = None;
        self.has_timestamps_in_batch = false;
        self.sum_compute_ran = false;
    }

    pub(crate) fn finish_active_slab(&mut self) {
        if let Some((slab, _)) = self.active_ts_slab.take() {
            self.timestamp_batches.push(slab);
        }
    }

    pub(crate) fn has_timestamps(&self) -> bool {
        self.has_timestamps_in_batch
    }

    pub(crate) fn has_pending_reports(&self) -> bool {
        !self.pending_rows.is_empty()
    }

    fn push_pending_query(&mut self, id: usize, query: Query) {
        if let Some((single_id, list)) = &mut self.pending_single {
            if *single_id == id {
                list.push(query);
                return;
            }
            self.pending_extra.entry(id).or_default().push(query);
        } else {
            self.pending_single = Some((id, smallvec::smallvec![query]));
        }
    }

    fn take_pending_queries(&mut self, id: usize) -> Option<SmallVec<[Query; 2]>> {
        if self
            .pending_single
            .as_ref()
            .is_some_and(|(single_id, _)| *single_id == id)
        {
            return self.pending_single.take().map(|(_, list)| list);
        }
        self.pending_extra.remove(&id)
    }

    fn pending_len(&self, id: usize) -> usize {
        if let Some((single_id, list)) = &self.pending_single
            && *single_id == id
        {
            return list.len();
        }
        self.pending_extra.get(&id).map_or(0, SmallVec::len)
    }

    fn record_pending_dst_raw(&mut self, buf: vk::Buffer, lo: u64, hi: u64) {
        self.pending_dst_ranges.push((buf, lo, hi));
        if let Some((_, bound_lo, bound_hi)) = self
            .pending_dst_bounds
            .iter_mut()
            .find(|(b, _, _)| *b == buf)
        {
            *bound_lo = (*bound_lo).min(lo);
            *bound_hi = (*bound_hi).max(hi);
        } else {
            self.pending_dst_bounds.push((buf, lo, hi));
        }
    }

    #[inline]
    pub(crate) fn overlaps_bounds(&self, span: &Span) -> bool {
        if self.pending_dst_bounds.is_empty() {
            return false;
        }
        let end = span.offset + span.len;
        if self.pending_dst_bounds.len() == 1 {
            let (buf, lo, hi) = self.pending_dst_bounds[0];
            return buf == span.buffer.handle && span.offset < hi && lo < end;
        }
        self.pending_dst_bounds
            .iter()
            .any(|&(buf, lo, hi)| buf == span.buffer.handle && span.offset < hi && lo < end)
    }

    pub(crate) fn overlaps_span(&self, span: &Span) -> bool {
        if !self.overlaps_bounds(span) {
            return false;
        }
        let end = span.offset + span.len;
        self.pending_dst_ranges
            .iter()
            .any(|&(buf, lo, hi)| buf == span.buffer.handle && span.offset < hi && lo < end)
    }

    pub(crate) fn overlaps_any_slice(&self, slices: &[PhysicalSlice]) -> bool {
        !self.pending_dst_ranges.is_empty() && slices.iter().any(|s| self.overlaps_span(&s.span))
    }

    pub(crate) fn should_flush_before_append(
        &self,
        ctx: &Context,
        extra_copies: usize,
        needs_ts: bool,
    ) -> bool {
        if self.pending_rows.len() >= MAX_PENDING_ROWS
            || self.pending_copies_count + extra_copies > MAX_PENDING_COPIES
            || self.pending_counters.len() >= 250
            || self.pending_dst_buffers.len() >= 250
        {
            return true;
        }
        needs_ts
            && !timestamp::host_query_reset(ctx)
            && self
                .active_ts_slab
                .as_ref()
                .is_none_or(|(_, next)| *next >= TS_SLAB_SLOTS)
    }

    pub(crate) fn pending_sample_count(&self, samples: &Samples) -> usize {
        self.pending_len(samples.identity())
            + usize::from(
                self.active
                    .as_ref()
                    .is_some_and(|a| a.owner_id == samples.identity()),
            )
    }

    pub(crate) fn begin_draw(
        &mut self,
        cmd: vk::CommandBuffer,
        samples: Option<&Samples>,
        policy: SamplePolicy,
    ) -> Result<(), Error> {
        let Some(owner) = samples else {
            self.close_active(cmd);
            return Ok(());
        };
        if policy == SamplePolicy::Skip {
            self.close_active(cmd);
            return Ok(());
        }
        let owner_id = owner.identity();
        let precise = policy == SamplePolicy::Precise;
        if let Some(active) = &self.active {
            if active.owner_id == owner_id && active.precise == precise {
                return Ok(());
            }
            self.close_active(cmd);
        }
        let query = self.take_query(owner)?;
        query.begin(cmd, precise);
        self.active = Some(ActiveQuery {
            owner_id,
            query,
            precise,
        });
        Ok(())
    }

    fn take_query(&mut self, owner: &Samples) -> Result<Query, Error> {
        let owner_id = owner.identity();
        if let Some((cached_id, cache)) = &mut self.query_cache {
            if *cached_id == owner_id
                && let Some(query) = cache.pop()
            {
                return Ok(query);
            }
            if *cached_id != owner_id {
                cache.clear();
                *cached_id = owner_id;
            }
            Query::append(owner, 64, cache)?;
            cache.reverse();
            return cache
                .pop()
                .ok_or(Error::Invalid("query allocation returned empty batch"));
        }
        let mut cache = Vec::with_capacity(64);
        Query::append(owner, 64, &mut cache)?;
        cache.reverse();
        let query = cache
            .pop()
            .ok_or(Error::Invalid("query allocation returned empty batch"))?;
        self.query_cache = Some((owner_id, cache));
        Ok(query)
    }

    pub(crate) fn close_active(&mut self, cmd: vk::CommandBuffer) {
        if let Some(active) = self.active.take() {
            active.query.end(cmd);
            self.push_pending_query(active.owner_id, active.query);
        }
    }

    fn intern_counter(&mut self, counter: &Span) -> u8 {
        if let Some(idx) = self.pending_counters.iter().position(|c| {
            Arc::ptr_eq(&c.buffer, &counter.buffer)
                && c.offset == counter.offset
                && c.len == counter.len
        }) {
            return idx as u8;
        }
        let idx = self.pending_counters.len();
        debug_assert!(idx < usize::from(u8::MAX));
        self.pending_counters.push(counter.clone());
        idx as u8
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
        cmd: vk::CommandBuffer,
        engine: &Arc<timestamp::Engine>,
        top: bool,
    ) -> Result<(vk::QueryPool, u32, vk::Buffer, u64, u64), Error> {
        let needs_new = self
            .active_ts_slab
            .as_ref()
            .is_none_or(|(_, next)| *next >= TS_SLAB_SLOTS);
        if needs_new {
            if let Some((old, _)) = self.active_ts_slab.take() {
                self.timestamp_batches.push(old);
            }
            let batch = timestamp::Batch::new(engine, TS_SLAB_SLOTS)?;
            batch.reset_run(cmd, TS_SLAB_SLOTS);
            self.active_ts_slab = Some((batch, 0));
        }
        let (batch, next) = self.active_ts_slab.as_mut().unwrap();
        let slot = *next;
        *next += 1;
        let res = batch.sample_slot_raw(cmd, slot, top);
        self.has_timestamps_in_batch = true;
        Ok(res)
    }

    pub(crate) fn queue_sample_reset(&mut self, cmd: vk::CommandBuffer, samples: &Samples) {
        self.close_active(cmd);
        if let Some(old) = self.take_pending_queries(samples.identity()) {
            self.consumed_queries.extend(old);
        }
        if self.pending_engine.is_none() {
            self.pending_engine = Some(samples.engine().clone());
        }
        let counter_idx = self.intern_counter(samples.words());
        self.pending_rows.push(PendingRow {
            kind: 0,
            counter_idx,
            dst_buf_idx: u8::MAX,
            dst_offset: 0,
            dst_len: 0,
            epoch_bda: 0,
            tick_copy: None,
            queries: SmallVec::new(),
        });
    }

    pub(crate) fn queue_sample_report(
        &mut self,
        ctx: &Arc<Context>,
        cmd: vk::CommandBuffer,
        engine: &Arc<timestamp::Engine>,
        samples: &Samples,
        dst: &Span,
    ) -> Result<(), Error> {
        self.queue_sample_report_ref(ctx, cmd, engine, samples, &dst.buffer, dst.offset, dst.len)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn queue_sample_report_ref(
        &mut self,
        ctx: &Arc<Context>,
        cmd: vk::CommandBuffer,
        engine: &Arc<timestamp::Engine>,
        samples: &Samples,
        dst_buf: &Arc<crate::allocation::Buffer>,
        dst_offset: u64,
        dst_len: u64,
    ) -> Result<(), Error> {
        self.close_active(cmd);
        let queries = self
            .take_pending_queries(samples.identity())
            .unwrap_or_default();
        let tick_copy = if ctx.timestamps.is_some() {
            Some(self.alloc_timestamp(cmd, engine, false)?)
        } else {
            None
        };
        let epoch_bda = if ctx.timestamps.is_some() {
            engine.epoch_address()
        } else {
            0
        };
        if self.pending_engine.is_none() {
            self.pending_engine = Some(engine.clone());
        }
        self.pending_copies_count += queries.len() + usize::from(tick_copy.is_some());
        self.record_pending_dst_raw(dst_buf.handle, dst_offset, dst_offset + dst_len);
        let counter_idx = self.intern_counter(samples.words());
        let dst_buf_idx = self.intern_dst_buffer(dst_buf);
        self.pending_rows.push(PendingRow {
            kind: 3,
            counter_idx,
            dst_buf_idx,
            dst_offset,
            dst_len,
            epoch_bda,
            tick_copy,
            queries,
        });
        Ok(())
    }

    pub(crate) fn queue_timestamp_report(
        &mut self,
        cmd: vk::CommandBuffer,
        engine: &Arc<timestamp::Engine>,
        dst: &Span,
        top: bool,
    ) -> Result<(), Error> {
        self.queue_timestamp_report_ref(cmd, engine, &dst.buffer, dst.offset, dst.len, top)
    }

    pub(crate) fn queue_timestamp_report_ref(
        &mut self,
        cmd: vk::CommandBuffer,
        engine: &Arc<timestamp::Engine>,
        dst_buf: &Arc<crate::allocation::Buffer>,
        dst_offset: u64,
        dst_len: u64,
        top: bool,
    ) -> Result<(), Error> {
        self.close_active(cmd);
        let tick_copy = self.alloc_timestamp(cmd, engine, top)?;
        if self.pending_engine.is_none() {
            self.pending_engine = Some(engine.clone());
        }
        self.pending_copies_count += 1;
        self.record_pending_dst_raw(dst_buf.handle, dst_offset, dst_offset + dst_len);
        let dst_buf_idx = self.intern_dst_buffer(dst_buf);
        self.pending_rows.push(PendingRow {
            kind: 2,
            counter_idx: u8::MAX,
            dst_buf_idx,
            dst_offset,
            dst_len,
            epoch_bda: engine.epoch_address(),
            tick_copy: Some(tick_copy),
            queries: SmallVec::new(),
        });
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
        if self.pending_rows.is_empty() {
            return Ok(false);
        }
        let rows = std::mem::take(&mut self.pending_rows);
        let counters = std::mem::take(&mut self.pending_counters);
        let dst_buffers = std::mem::take(&mut self.pending_dst_buffers);
        self.pending_dst_ranges.clear();
        self.pending_dst_bounds.clear();
        self.pending_copies_count = 0;
        let engine = self
            .pending_engine
            .take()
            .ok_or(Error::Invalid("missing report engine"))?;

        // Isolated counter reset with no reports: plain vkCmdFillBuffer without compute dispatch.
        if rows.len() == 1 && rows[0].kind == 0 && rows[0].counter_idx != u8::MAX {
            let counter = &counters[usize::from(rows[0].counter_idx)];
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

        // Collect all occlusion and timestamp query copies in this flush.
        let mut copy_items: Vec<(vk::QueryPool, u32, vk::Buffer, u64)> =
            Vec::with_capacity(rows.len() * 2);
        for row in &rows {
            for q in &row.queries {
                let (pool, idx, buf, _, off) = q.result_raw();
                copy_items.push((pool, idx, buf, off));
            }
            if let Some((pool, slot, buf, off, _)) = row.tick_copy {
                copy_items.push((pool, slot, buf, off));
            }
        }

        if !copy_items.is_empty() {
            if self.sum_compute_ran {
                let mem = [vk::MemoryBarrier2::default()
                    .src_stage_mask(P::COMPUTE_SHADER)
                    .src_access_mask(A::SHADER_STORAGE_READ)
                    .dst_stage_mask(P::COPY)
                    .dst_access_mask(A::TRANSFER_WRITE)];
                unsafe {
                    ctx.vk.cmd_pipeline_barrier2(
                        cmd,
                        &vk::DependencyInfo::default().memory_barriers(&mem),
                    );
                }
                self.sum_compute_ran = false;
            }
            copy_items.sort_unstable_by_key(|&(pool, idx, _, _)| (pool.as_raw(), idx));
            let mut runs: SmallVec<[(vk::QueryPool, u32, u32, vk::Buffer, u64); 8]> =
                SmallVec::new();
            for (pool, idx, buf, off) in copy_items {
                if let Some(last) = runs.last_mut()
                    && last.0 == pool
                    && last.1 + last.2 == idx
                    && last.3 == buf
                    && last.4 + u64::from(last.2) * 8 == off
                {
                    last.2 += 1;
                } else {
                    runs.push((pool, idx, 1, buf, off));
                }
            }
            let mut copy_barriers: SmallVec<[vk::BufferMemoryBarrier2<'static>; 8]> =
                SmallVec::with_capacity(runs.len());
            for (r_idx, &(pool, first, count, buf, off)) in runs.iter().enumerate() {
                let flags = vk::QueryResultFlags::TYPE_64
                    | if r_idx == 0 || !ctx.is_radv {
                        vk::QueryResultFlags::WAIT
                    } else {
                        vk::QueryResultFlags::empty()
                    };
                unsafe {
                    ctx.vk
                        .cmd_copy_query_pool_results(cmd, pool, first, count, buf, off, 8, flags);
                }
                copy_barriers.push(
                    vk::BufferMemoryBarrier2::default()
                        .buffer(buf)
                        .offset(off)
                        .size(u64::from(count) * 8)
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

        // Synchronize deduplicated counters & coalesced guest destination spans in one barrier batch.
        {
            let mut dst_intervals: Vec<(u64, u64, u64, usize)> = Vec::with_capacity(rows.len());
            for row in &rows {
                if row.dst_len != 0 && row.dst_buf_idx != u8::MAX {
                    let b_idx = usize::from(row.dst_buf_idx);
                    dst_intervals.push((
                        dst_buffers[b_idx].handle.as_raw(),
                        row.dst_offset,
                        row.dst_offset + row.dst_len,
                        b_idx,
                    ));
                }
            }
            dst_intervals.sort_unstable_by_key(|&(h, s, _, _)| (h, s));
            let mut coalesced_dsts: Vec<Span> = Vec::with_capacity(dst_intervals.len().min(32));
            for (h, s, e, b_idx) in dst_intervals {
                if let Some(last) = coalesced_dsts.last_mut()
                    && last.buffer.handle.as_raw() == h
                    && s <= last.offset + last.len
                {
                    let end = (last.offset + last.len).max(e);
                    last.len = end - last.offset;
                } else {
                    coalesced_dsts.push(Span {
                        buffer: dst_buffers[b_idx].clone(),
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

        let row_count = rows.len();
        let extra_ptrs: usize = rows
            .iter()
            .filter(|r| r.queries.len() > 1)
            .map(|r| r.queries.len())
            .sum();
        let mut table: Vec<u64> = Vec::with_capacity(row_count * 8 + extra_ptrs);
        let mut pointers: Vec<u64> = Vec::with_capacity(extra_ptrs);
        let pointer_base = (row_count * 8) as u64;

        for mut row in rows {
            let counter_bda = if row.counter_idx != u8::MAX {
                let s = &counters[usize::from(row.counter_idx)];
                s.buffer.address + s.offset
            } else {
                0
            };
            let dst_bda = if row.dst_buf_idx != u8::MAX {
                dst_buffers[usize::from(row.dst_buf_idx)].address + row.dst_offset
            } else {
                0
            };
            let tick_bda = row.tick_copy.map_or(0, |(_, _, _, _, bda)| bda);
            let qcount = row.queries.len() as u64;
            let src_word = match row.queries.len() {
                0 => 0,
                1 => {
                    let (_, _, _, addr, off) = row.queries[0].result_raw();
                    addr + off
                }
                _ => {
                    let base = pointer_base + pointers.len() as u64;
                    for q in &row.queries {
                        let (_, _, _, addr, off) = q.result_raw();
                        pointers.push(addr + off);
                    }
                    base
                }
            };
            table.extend_from_slice(&[
                row.kind,
                counter_bda,
                dst_bda,
                row.epoch_bda,
                tick_bda,
                src_word,
                qcount,
                0,
            ]);
            self.consumed_queries.extend(row.queries.drain(..));
        }
        table.extend(pointers);
        append_cohort_directory(&mut table, row_count);

        let table_span = engine.report_data(&table)?;
        engine.report_commands_address(
            cmd,
            table_span.buffer.address + table_span.offset,
            row_count as u32,
        );
        self.report_tables.push(table_span.buffer);
        self.sum_compute_ran = true;
        Ok(true)
    }
}

/// Append a 32-lane parallel cohort directory at `words[7]` when all phases
/// start from a counter reset (or contain only timestamps) and all counter and
/// destination spans are mutually disjoint.
fn append_cohort_directory(words: &mut Vec<u64>, count: usize) {
    const ROW: usize = 8;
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
