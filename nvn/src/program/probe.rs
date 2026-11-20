//! Diagnostic endpoint stamps between sealed programs. Each sampled submit
//! owns fresh queries. Never reset a query behind another in-flight execution.
use super::{Compiled, ordered};
use crate::{Error, Program, commands::Op, context::Context};
use ash::vk;
use std::{collections::VecDeque, sync::Arc, time::Instant};
mod detail;
use detail::Detail;
pub(super) use detail::Marks;

const MAX_MARKS: usize = 4096;
const MAX_DETAILED: usize = 4;

#[derive(Default)]
pub(crate) struct Probe {
    pub generation: Option<fn() -> u64>,
    sampled_generation: u64,
    remaining: usize,
    phased: bool,
    detailed_remaining: usize,
    pending: VecDeque<(u64, Sample)>,
}

impl Probe {
    pub(crate) fn arm(&mut self, generation: fn() -> u64) {
        self.generation = Some(generation);
        self.phased = std::env::var_os("ZELDA_NVN_PROBE_PHASE_FILE").is_some();
    }

    pub(crate) fn begin(
        &mut self,
        ctx: &Arc<Context>,
        lists: &[Program],
    ) -> Result<Option<Sample>, Error> {
        let generation = self.generation.map_or(0, |generation| generation());
        if generation == 0 {
            return Ok(None);
        }
        if generation > self.sampled_generation {
            self.sampled_generation = generation;
            self.remaining = MAX_MARKS;
            // The route controller uses generation 1 for verified Options.
            self.detailed_remaining = if self.phased && generation == 1 {
                MAX_DETAILED
            } else {
                0
            };
        }
        let count = lists.len() + 1;
        if count > self.remaining {
            return Ok(None);
        }
        if self.remaining == MAX_MARKS {
            ctx.renderer.trace_clock();
        }
        self.remaining -= count;
        let detail_slot = (self.detailed_remaining != 0)
            .then(|| lists.iter().position(|p| detail::eligible(&p.0)))
            .flatten();
        self.detailed_remaining -= usize::from(detail_slot.is_some());
        Sample::new(ctx, lists, generation, detail_slot).map(Some)
    }

    pub(crate) fn retain(&mut self, value: u64, sample: Sample) {
        eprintln!(
            "nvn.probe_admit phase={} owner={} batch={value} programs={}",
            sample.generation,
            sample.ctx.renderer.trace_owner(),
            sample.labels.len()
        );
        self.pending.push_back((value, sample));
    }

    pub(crate) fn retire(&mut self, done: u64) {
        while self
            .pending
            .front()
            .is_some_and(|(value, _)| *value <= done)
        {
            let (value, sample) = self.pending.pop_front().unwrap();
            sample.report(value);
        }
    }
}

pub(crate) struct Sample {
    ctx: Arc<Context>,
    pool: vk::CommandPool,
    queries: vk::QueryPool,
    marks: Vec<vk::CommandBuffer>,
    labels: Vec<String>,
    detail: Option<Detail>,
    start: Instant,
    generation: u64,
}

impl Sample {
    fn new(
        ctx: &Arc<Context>,
        lists: &[Program],
        generation: u64,
        detail_slot: Option<usize>,
    ) -> Result<Self, Error> {
        let bits = ctx.caps.timestamp_bits;
        if !(1..=64).contains(&bits) {
            return Err(Error::Invalid("no queue timestamp support"));
        }
        let d = &ctx.vk;
        let count = lists.len() as u32 + 1;
        let pool = unsafe {
            d.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        }?;
        let mut s = Self {
            ctx: ctx.clone(),
            pool,
            queries: vk::QueryPool::null(),
            marks: vec![],
            labels: vec![],
            detail: None,
            start: Instant::now(),
            generation,
        };
        unsafe {
            s.queries = d.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(count),
                None,
            )?;
            s.marks = d.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(count),
            )?;
            for (i, &cmd) in s.marks.iter().enumerate() {
                d.begin_command_buffer(
                    cmd,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )?;
                if i == 0 {
                    d.cmd_reset_query_pool(cmd, s.queries, 0, count);
                }
                d.cmd_write_timestamp2(
                    cmd,
                    vk::PipelineStageFlags2::ALL_COMMANDS,
                    s.queries,
                    i as u32,
                );
                d.end_command_buffer(cmd)?;
            }
        }
        s.labels = lists.iter().map(Program::diagnostic_label).collect();
        if let Some(slot) = detail_slot {
            match Detail::record(&lists[slot].0, pool, slot) {
                Ok(detailed) => s.detail = Some(detailed),
                Err(error) => eprintln!(
                    "nvn.gpu_op phase={generation} slot={slot} not_recorded={error:?}; using sealed program"
                ),
            }
        }
        Ok(s)
    }

    pub(crate) fn interleave(&self, buffers: &mut Vec<vk::CommandBufferSubmitInfo<'static>>) {
        let originals = std::mem::take(buffers);
        buffers.reserve(originals.len() * 2 + 1);
        for (slot, (mut info, &mark)) in originals.into_iter().zip(&self.marks).enumerate() {
            if let Some(detail) = &self.detail
                && detail.slot == slot
            {
                info.command_buffer = detail.cmd;
            }
            buffers.push(vk::CommandBufferSubmitInfo::default().command_buffer(mark));
            buffers.push(info);
        }
        buffers.push(
            vk::CommandBufferSubmitInfo::default().command_buffer(*self.marks.last().unwrap()),
        );
    }

    fn report(&self, value: u64) {
        let generation = self.generation;
        let owner = self.ctx.renderer.trace_owner();
        let mut times = vec![0u64; self.marks.len()];
        let bits = self.ctx.caps.timestamp_bits;
        let period = f64::from(self.ctx.caps.limits.timestamp_period);
        let result = unsafe {
            self.ctx.vk.get_query_pool_results(
                self.queries,
                0,
                &mut times,
                vk::QueryResultFlags::TYPE_64,
            )
        };
        if result.is_err()
            || self.start.elapsed().as_secs_f64() * 1e9 >= period * 2f64.powi(bits as i32)
        {
            eprintln!(
                "nvn.gpu_program batch={value} owner={owner} phase={generation} unavailable={result:?} (result or ambiguous wrap)"
            );
            return;
        }
        let mask = u64::MAX >> (64 - bits);
        for (slot, (w, label)) in times.windows(2).zip(&self.labels).enumerate() {
            let ns = ((w[1].wrapping_sub(w[0]) & mask) as f64 * period).round() as u64;
            eprintln!(
                "nvn.gpu_program batch={value} slot={slot} ns={ns} ops={label} owner={owner} ticks_begin={} ticks_end={} period_ns={period} valid_bits={bits} phase={generation}",
                w[0], w[1]
            );
        }
        if let Some(detail) = &self.detail {
            detail.report(value, generation, owner, bits, period);
        }
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        unsafe {
            self.ctx.vk.destroy_command_pool(self.pool, None);
            self.ctx.vk.destroy_query_pool(self.queries, None);
        }
    }
}

impl Program {
    pub fn diagnostic_label(&self) -> String {
        label(&self.0)
    }
}

fn label(p: &Compiled) -> String {
    let mut ops = std::collections::BTreeMap::new();
    for op in ordered::interleaved(&p.source, &p._bridges, &p._launches) {
        *ops.entry(kind(op)).or_insert(0) += 1;
    }
    ops.into_iter()
        .map(|(k, n)| format!("{k}:{n}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn kind(op: &Op) -> &'static str {
    match op {
        Op::Timestamp(_) => "timestamp",
        Op::Scene(_) => "scene",
        Op::TileTransfer(t) if t.to_image() => "detile",
        Op::TileTransfer(_) => "retile",
        Op::Astc(_) => "astc",
        Op::ReadBlocks(_) => "read_astc_blocks",
        Op::CopyImage(_) => "copy_image",
        Op::Regions(_) => "region",
        Op::Clear(_) | Op::ClearTexture(_) => "clear",
        Op::Launch(l) => l.kind(),
        Op::Copy { .. } => "copy",
        Op::Fill { .. } => "fill",
        Op::Image(_) => "image",
        Op::InitializeImage(_) => "init",
        Op::UploadImage(_) => "upload_image",
        Op::Barrier => "barrier",
        Op::HostRead(_) => "host_read",
    }
}
