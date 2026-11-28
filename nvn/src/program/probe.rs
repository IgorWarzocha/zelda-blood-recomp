//! Diagnostic endpoint stamps between sealed programs, with storage leased
//! until the exact sampled submit physically retires.
use super::Compiled;
use crate::{Error, Program, commands::Op, context::Context};
use ash::vk;
use std::{collections::VecDeque, sync::Arc, time::Instant};
mod detail;
mod planes;
mod stamps;
use detail::Detail;
pub(super) use detail::Marks;
use stamps::{Cache, MAX_PENDING, MAX_PENDING_MARKS, Stamps};

const MAX_MARKS: usize = 4096;
const MAX_DETAILED: usize = 4;
const DRAW_DETAIL_SPACING: usize = 24;

#[derive(Default)]
pub(crate) struct Probe {
    pub generation: Option<fn() -> u64>,
    sampled_generation: u64,
    remaining: usize,
    phased: bool,
    detailed_remaining: usize,
    draw_detail_at: usize,
    launches_remaining: usize,
    indirect_detail: bool,
    compute_detail: bool,
    draw_detail: bool,
    query_detail: bool,
    pending: VecDeque<(u64, Sample)>,
    pending_marks: usize,
    cache: Cache,
    pressure_skips: u64,
    peak_pending: usize,
    peak_marks: usize,
    planes: planes::Planes,
}

impl Probe {
    pub(crate) fn arm(&mut self, generation: fn() -> u64) {
        self.generation = Some(generation);
        self.phased = std::env::var_os("ZELDA_NVN_PROBE_PHASE_FILE").is_some();
        self.indirect_detail =
            std::env::var("ZELDA_NVN_PROBE_DETAIL").as_deref() == Ok("indirect-compute");
        self.compute_detail = std::env::var("ZELDA_NVN_PROBE_DETAIL").as_deref() == Ok("compute");
        self.draw_detail = std::env::var("ZELDA_NVN_PROBE_DETAIL").as_deref() == Ok("draw");
        self.query_detail = std::env::var("ZELDA_NVN_PROBE_DETAIL").as_deref() == Ok("query-draw");
    }

    pub(crate) fn begin(
        &mut self,
        ctx: &Arc<Context>,
        lists: &[Program],
        next_batch: u64,
    ) -> Result<Option<Sample>, Error> {
        let generation = self.generation.map_or(0, |generation| generation());
        if generation == 0 {
            return Ok(None);
        }
        if generation > self.sampled_generation {
            self.sampled_generation = generation;
            self.planes.gap();
            self.remaining = MAX_MARKS;
            self.draw_detail_at = MAX_MARKS;
            self.launches_remaining = MAX_LAUNCHES;
            // The route controller uses generation 1 for verified Options.
            self.detailed_remaining = if self.query_detail {
                MAX_DETAILED
            } else if self.compute_detail || self.draw_detail {
                64
            } else if (self.phased && generation == 1) || self.indirect_detail {
                MAX_DETAILED
            } else {
                0
            };
        }
        let count = lists.len() + 1;
        if count > self.remaining {
            self.planes.gap();
            return Ok(None);
        }
        let capacity = count.next_power_of_two();
        if self.pending.len() == MAX_PENDING || self.pending_marks + capacity > MAX_PENDING_MARKS {
            self.planes.gap();
            self.pressure_skips += 1;
            if self.pressure_skips.is_power_of_two() {
                eprintln!(
                    "nvn.probe_pressure phase={generation} capacity={capacity} pending={} pending_marks={} skipped_submits={}",
                    self.pending.len(),
                    self.pending_marks,
                    self.pressure_skips,
                );
            }
            return Ok(None);
        }
        if self.remaining == MAX_MARKS {
            ctx.renderer.trace_clock();
        }
        self.remaining -= count;
        let detail_slot = (self.detailed_remaining != 0
            && (!self.draw_detail || self.remaining <= self.draw_detail_at))
            .then(|| {
                let eligible = lists.iter().enumerate().filter_map(|(slot, p)| {
                    let encoding = p.0.encoding().ok()?;
                    if encoding.command_count() != 1 || encoding.generated_use().is_some() {
                        return None;
                    }
                    detail::score(
                        &p.0,
                        self.indirect_detail,
                        self.compute_detail,
                        self.draw_detail,
                        self.query_detail,
                    )
                    .map(|score| (score, std::cmp::Reverse(slot)))
                });
                if self.draw_detail {
                    eligible.max()
                } else {
                    eligible.into_iter().next()
                }
            })
            .flatten()
            .map(|(_, std::cmp::Reverse(slot))| {
                // Spread the draw census over the existing program marks
                // instead of spending the entire budget on the first pass.
                if self.draw_detail {
                    self.draw_detail_at = self.remaining.saturating_sub(DRAW_DETAIL_SPACING);
                }
                (slot, self.query_detail || self.draw_detail)
            });
        self.detailed_remaining -= usize::from(detail_slot.is_some());
        let command_counts = lists
            .iter()
            .map(|program| {
                program
                    .0
                    .encoding()
                    .map(|encoding| encoding.command_count())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let stamps = self.cache.acquire(ctx, capacity)?;
        let planes = if self.phased && generation == 1 {
            self.planes.sample(next_batch, lists)
        } else {
            Vec::new()
        };
        let remaining = self.launches_remaining;
        let launches = capture_launches(lists, &mut self.launches_remaining);
        if remaining != 0 && self.launches_remaining == 0 {
            eprintln!(
                "nvn.gpu_launch_limit phase={generation} limit={}",
                MAX_LAUNCHES
            );
        }
        Ok(Some(Sample::new(
            stamps,
            lists,
            command_counts,
            generation,
            detail_slot,
            planes,
            launches,
        )))
    }

    pub fn discard_lineage(&mut self) {
        self.planes.gap();
    }

    pub(crate) fn retain(&mut self, value: u64, sample: Sample) {
        eprintln!(
            "nvn.probe_admit phase={} owner={} batch={value} programs={}",
            sample.generation,
            sample.stamps.ctx.renderer.trace_owner(),
            sample.labels.len()
        );
        self.pending_marks += sample.stamps.marks.len();
        self.pending.push_back((value, sample));
        self.peak_pending = self.peak_pending.max(self.pending.len());
        self.peak_marks = self.peak_marks.max(self.pending_marks);
    }

    pub(crate) fn retire(&mut self, done: u64) {
        while self
            .pending
            .front()
            .is_some_and(|(value, _)| *value <= done)
        {
            let (value, sample) = self.pending.pop_front().unwrap();
            sample.report(value);
            self.pending_marks -= sample.stamps.marks.len();
            self.cache.recycle(sample.stamps);
        }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        if self.generation.is_some() {
            self.cache
                .report(self.pressure_skips, self.peak_pending, self.peak_marks);
        }
    }
}

pub(crate) struct Sample {
    stamps: Stamps,
    labels: Vec<String>,
    command_counts: Vec<usize>,
    detail: Option<Detail>,
    planes: Vec<String>,
    launches: Vec<String>,
    start: Instant,
    generation: u64,
}

impl Sample {
    fn new(
        stamps: Stamps,
        lists: &[Program],
        command_counts: Vec<usize>,
        generation: u64,
        detail_slot: Option<(usize, bool)>,
        planes: Vec<String>,
        launches: Vec<String>,
    ) -> Self {
        let start = Instant::now();
        let labels = lists.iter().map(Program::diagnostic_label).collect();
        let detail = detail_slot.and_then(|(slot, queries)| match Detail::record(&lists[slot].0, slot, queries) {
            Ok(detailed) => Some(detailed),
            Err(error) => {
                eprintln!(
                    "nvn.gpu_op phase={generation} slot={slot} not_recorded={error:?}; using sealed program"
                );
                None
            }
        });
        Self {
            stamps,
            labels,
            command_counts,
            detail,
            planes,
            launches,
            start,
            generation,
        }
    }

    pub(crate) fn interleave(&self, buffers: &mut Vec<vk::CommandBufferSubmitInfo<'static>>) {
        let originals = std::mem::take(buffers);
        debug_assert_eq!(originals.len(), self.command_counts.iter().sum::<usize>());
        buffers.reserve(originals.len() + self.labels.len() + 1);
        let mut originals = originals.into_iter();
        for (slot, (&count, &mark)) in self
            .command_counts
            .iter()
            .zip(&self.stamps.marks)
            .enumerate()
        {
            debug_assert_ne!(count, 0);
            buffers.push(vk::CommandBufferSubmitInfo::default().command_buffer(mark));
            // An endpoint brackets the complete original programme. Interior
            // generated and semantic commands keep their accepted order.
            for mut info in originals.by_ref().take(count) {
                if count == 1
                    && let Some(detail) = &self.detail
                    && detail.slot == slot
                {
                    info.command_buffer = detail.cmd;
                }
                buffers.push(info);
            }
        }
        debug_assert!(originals.next().is_none());
        buffers.push(
            vk::CommandBufferSubmitInfo::default()
                .command_buffer(self.stamps.marks[self.labels.len()]),
        );
    }

    fn report(&self, value: u64) {
        let generation = self.generation;
        let ctx = &self.stamps.ctx;
        let owner = ctx.renderer.trace_owner();
        let mut times = vec![0u64; self.labels.len() + 1];
        let bits = ctx.caps.timestamp_bits;
        let period = f64::from(ctx.caps.limits.timestamp_period);
        let result = self.stamps.results(&mut times);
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
        for line in &self.planes {
            eprintln!("{line} batch={value} phase={generation} owner={owner}");
        }
        for line in &self.launches {
            eprintln!("nvn.gpu_launch batch={value} phase={generation} owner={owner} {line}");
        }
    }
}

impl Program {
    pub fn diagnostic_label(&self) -> String {
        label(&self.0)
    }

    pub(crate) fn trace_raw_writers(
        &self,
        mut visit: impl FnMut(usize, &'static str, &crate::allocation::Span),
    ) {
        for (index, op) in self.0.ops().enumerate() {
            super::buffers::visit(op, |span, scope| {
                if scope.write {
                    visit(index, kind(op), span);
                }
            });
        }
    }
}

fn label(p: &Compiled) -> String {
    let mut ops = std::collections::BTreeMap::new();
    let (mut resolved, mut batches) = (0, 0);
    for op in p.ops() {
        *ops.entry(kind(op)).or_insert(0) += 1;
        if let Op::SampleReduce(queries) = op {
            resolved += queries.len();
            batches += queries.len().div_ceil(crate::samples::BATCH_QUERIES);
        }
    }
    if let Ok(encoding) = p.encoding() {
        if !encoding.samples.slots.is_empty() {
            ops.insert("sample_query", encoding.samples.slots.len());
        }
        for (name, count) in [
            "render_scope",
            "render_continued",
            "image_scoped_acquire",
            "attachment_acquire_removed",
            "rate_conversions",
            "rate_reused",
            "color_store_none",
            "depth_store_none",
            "stencil_store_none",
        ]
        .into_iter()
        .zip(encoding.rendering_work)
        {
            if count != 0 {
                ops.insert(name, count as usize);
            }
        }
        for (name, count) in [
            "buffer_entry_dependencies",
            "buffer_dependency_points",
            "buffer_dependency_ranges",
            "buffer_dependency_bytes",
        ]
        .into_iter()
        .zip(encoding.buffer_work)
        {
            if count != 0 {
                ops.insert(name, count as usize);
            }
        }
        for (name, count) in super::dependencies::WORK_NAMES
            .into_iter()
            .zip(encoding.dependency_work)
            .chain(
                crate::commands::CopyOrigin::NAMES
                    .into_iter()
                    .zip(encoding.copy_work),
            )
            .chain(
                crate::tiling::DETILE_WORK_NAMES
                    .into_iter()
                    .zip(encoding.detile_work),
            )
        {
            if count != 0 {
                ops.insert(name, count as usize);
            }
        }
        for (name, count) in [
            "cut_target",
            "cut_image",
            "cut_buffer",
            "cut_query_output",
            "cut_command",
            "cut_finish",
            "cut_store_policy",
        ]
        .into_iter()
        .zip(encoding.rendering_cuts)
        .chain(
            [
                "report_chunks",
                "report_query_copies",
                "report_query_values",
                "report_table_bytes",
                "max_report_steps",
                "report_chunk_splits",
                "report_reduction_splits",
                "report_parallel_chunks",
                "report_parallel_lanes",
                "report_parallel_alias_declines",
                "report_timestamp_copies",
            ]
            .into_iter()
            .zip(encoding.report_work),
        )
        .chain([
            ("query_flushes", encoding.query_work[3]),
            ("max_pending_outputs", encoding.query_work[4]),
        ]) {
            if count != 0 {
                ops.insert(name, count as usize);
            }
        }
        // These two legacy fields count logical reduction inputs/chunks. The
        // actual ReportBatch dispatches and WAIT copies are reported above.
        let (local_queries, local_batches) = encoding.samples.resolved_work();
        resolved += local_queries;
        batches += local_batches;
    }
    if batches != 0 {
        ops.insert("sample_results", resolved);
        ops.insert("sample_sums", batches);
    }
    ops.into_iter()
        .map(|(k, n)| format!("{k}:{n}"))
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn kind(op: &Op) -> &'static str {
    match op {
        Op::SampleReport(..) | Op::SampleBoundary(_, crate::samples::Boundary::Report) => {
            "sample_report"
        }
        Op::SampleBoundary(_, crate::samples::Boundary::Reset) => "sample_reset",
        Op::SampleReduce(_) => "sample_reduce",
        Op::Timestamp(_) => "timestamp",
        Op::Scene(_) => "scene",
        Op::TileTransfer(t) if t.to_image() => "detile",
        Op::TileTransfer(_) => "retile",
        Op::Astc(_) => "astc",
        Op::ReadBlocks(_) => "read_astc_blocks",
        Op::CopyImage(_) => "copy_image",
        Op::Regions(_) => "region",
        Op::Clear(_) | Op::ClearTexture(_) | Op::ColorMask(_) | Op::StencilMask(_) => "clear",
        Op::Launch(l) => l.kind(),
        Op::Copy { .. } => "copy",
        Op::CopyRegions(_) => "copy_regions",
        Op::Fill { .. } => "fill",
        Op::Image(_) => "image",
        Op::InitializeImage(_) => "init",
        Op::Barrier(_) => "barrier",
        Op::HostRead(_) => "host_read",
        Op::HostRaw(_) => "host_raw",
        Op::Compare(_) => "compare",
        Op::EventSignal(_) => "event_signal",
    }
}

// Bounded metadata joins for the exact native programs receiving GPU stamps.
const MAX_LAUNCHES: usize = 8192;

fn capture_launches(lists: &[Program], remaining: &mut usize) -> Vec<String> {
    let mut rows = Vec::new();
    for (slot, program) in lists.iter().enumerate() {
        for (op, command) in program.0.ops().enumerate() {
            let Op::Launch(launch) = command else {
                continue;
            };
            if *remaining == 0 {
                return rows;
            }
            *remaining -= 1;
            rows.push(format!(
                "slot={slot} op={op} kind={} {}",
                launch.kind(),
                launch.diagnostic()
            ));
        }
    }
    rows
}
