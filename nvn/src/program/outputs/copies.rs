//! Copy only issued query slots. Adjacent slots may share one WAIT copy.
use super::super::encode::synchronize_buffers_with;
use crate::{allocation::Span, context::Context, hazards::Ranges};
use ash::vk::{self, Handle};
use platform::fast_hash::FastHashMap;
use std::cell::RefCell;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

#[derive(Default)]
struct CmdScratchState {
    cmd: vk::CommandBuffer,
    external_war_ordered: bool,
    read_ranges: FastHashMap<vk::Buffer, Ranges>,
}

impl CmdScratchState {
    fn reset(&mut self, cmd: vk::CommandBuffer) {
        self.cmd = cmd;
        self.external_war_ordered = false;
        self.read_ranges.clear();
    }

    fn overlaps(&self, copies: &[Copy]) -> bool {
        copies.iter().any(|run| {
            self.read_ranges
                .get(&run.raw.buffer.handle)
                .is_some_and(|ranges| ranges.overlaps(run.raw.offset, run.raw.offset + run.raw.len))
        })
    }

    fn record_reads(&mut self, copies: &[Copy]) {
        for run in copies {
            self.read_ranges
                .entry(run.raw.buffer.handle)
                .or_default()
                .insert(run.raw.offset, run.raw.offset + run.raw.len);
        }
    }
}

thread_local! {
    static CMD_SCRATCH: RefCell<CmdScratchState> = RefCell::new(CmdScratchState::default());
}

pub(in crate::program) fn reset_thread_cmd() {
    CMD_SCRATCH.with(|cell| cell.borrow_mut().reset(vk::CommandBuffer::null()));
}

pub(in crate::program) struct Copy {
    pub pool: vk::QueryPool,
    pub slot: u32,
    pub timestamp: bool,
    pub raw: Span,
}

pub(in crate::program) fn record(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    mut copies: Vec<Copy>,
    mut acquire: Vec<vk::BufferMemoryBarrier2<'_>>,
    retained: Option<vk::MemoryBarrier2<'_>>,
    buffer_work: &mut [u64; 4],
) -> (u64, u64, u64) {
    copies.sort_unstable_by_key(|row| (row.pool.as_raw(), row.slot));
    copies.dedup_by(|a, b| {
        a.pool == b.pool
            && a.slot == b.slot
            && a.raw.buffer.handle == b.raw.buffer.handle
            && a.raw.offset == b.raw.offset
    });
    let values = copies.len() as u64;
    // Compact the admitted rows in place. A retained run starts at its
    // first issued slot, and the result span records its full extent.
    copies.dedup_by(|copy, run| {
        if run.pool == copy.pool
            && u64::from(run.slot) + run.raw.len / 8 == u64::from(copy.slot)
            && run.raw.buffer.handle == copy.raw.buffer.handle
            && run.raw.offset + run.raw.len == copy.raw.offset
        {
            run.raw.len += copy.raw.len;
            true
        } else {
            false
        }
    });
    if retained.is_none() && !copies.is_empty() {
        let host_reset = crate::timestamp::host_query_reset(ctx);
        let has_samples = copies.iter().any(|run| !run.timestamp);
        let needs_war = CMD_SCRATCH.with(|cell| {
            let mut state = cell.borrow_mut();
            if state.cmd != cmd {
                state.reset(cmd);
            }
            // With Vulkan 1.2 hostQueryReset, ordinary programs that own their
            // timestamp/sample slots physically retire before replay and pages
            // recycle only after all leases drop post-retirement, so pure
            // timestamp flushes have no cross-CB WAR hazard. Non-timestamp
            // sample flushes may still alias a prior Ledger `Op::SampleReduce`
            // or adopted trailing tape query before physical retirement, so
            // emit at most one prior-CB WAR barrier per CB when sample queries
            // are present (or without hostQueryReset). Within the same CB,
            // skip WAR whenever target scratch offsets do not overlap a prior
            // `reports.comp` read since the last WAR barrier.
            let needs_external = (!host_reset || has_samples) && !state.external_war_ordered;
            let needs_intra = state.overlaps(&copies);
            let emit = needs_external || needs_intra;
            if emit {
                state.external_war_ordered = true;
                state.read_ranges.clear();
            }
            state.record_reads(&copies);
            emit
        });
        if needs_war {
            // The private inputs only need WAR execution order here; the
            // earlier copy's release made its writes available. The precise
            // COPY -> COMPUTE edges stay below.
            let war = vk::MemoryBarrier2::default()
                .src_stage_mask(P::COMPUTE_SHADER)
                .dst_stage_mask(P::COPY);
            synchronize_buffers_with(ctx, cmd, &[], std::slice::from_ref(&war), buffer_work);
        }
    }
    // A tape's owned query slots are used at most once by its report rows
    // per execution. Trailing queries alone go to the issue ledger, and
    // tape replay requires physically retired execution.
    acquire.reserve(copies.len());
    let mut timestamp_calls = 0;
    let mut wait_calls = 0;
    for (index, run) in copies.iter().enumerate() {
        timestamp_calls += u64::from(run.timestamp);
        // On Mesa RADV (`radv_query.c`: `get_query_flush_bits` + `radv_query_shader`),
        // `VK_QUERY_RESULT_WAIT_BIT` emits `AC_BARRIER_SYNC_BOTTOM_OF_PIPE` for both
        // OCCLUSION and TIMESTAMP pools and is not read by the copy shader itself.
        // Issuing WAIT only on the first run performs ONE full EOP drain for every
        // already-ended query in this flush without stalling subsequent pool copies
        // behind the previous run's copy shader.
        let use_wait = index == 0 || !ctx.is_radv;
        let flags = if use_wait {
            wait_calls += 1;
            vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT
        } else {
            vk::QueryResultFlags::TYPE_64
        };
        unsafe {
            ctx.vk.cmd_copy_query_pool_results(
                cmd,
                run.pool,
                run.slot,
                (run.raw.len / 8) as u32,
                run.raw.buffer.handle,
                run.raw.offset,
                8,
                flags,
            );
        }
        acquire.push(
            vk::BufferMemoryBarrier2::default()
                .buffer(run.raw.buffer.handle)
                .offset(run.raw.offset)
                .size(run.raw.len)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .src_stage_mask(P::COPY)
                .src_access_mask(A::TRANSFER_WRITE)
                .dst_stage_mask(P::COMPUTE_SHADER)
                .dst_access_mask(A::SHADER_STORAGE_READ),
        );
    }
    // Query copies touch only private results, so report guest/counter
    // dependencies can share this acquire without delaying the copies.
    synchronize_buffers_with(ctx, cmd, &acquire, retained.as_slice(), buffer_work);
    (wait_calls, values, timestamp_calls)
}
