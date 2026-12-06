//! Strictly opt-in (`ZELDA_GPU_PASS_TIMING=1`) hardware `vkCmdWriteTimestamp2`
//! pass/op profiler. When unset, `enabled()` is a single relaxed load and zero
//! pools, vectors, or timestamps are allocated or recorded.
use crate::{Error, context::Context, draw::Draw, execute::Launch};
use ash::vk;
use std::{
    fmt::Write as _,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

const MAX_SPANS: u32 = 512;
const MAX_QUERIES: u32 = MAX_SPANS * 2;
const TOP_SPANS_PRINTED: usize = 16;

#[inline]
pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("ZELDA_GPU_PASS_TIMING")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    })
}

#[inline]
pub(crate) fn active() -> bool {
    enabled() && platform::frame_trace::active()
}

struct ReportConfig {
    min_ns: u64,
    min_batch: u64,
    max_prints: usize,
}

fn report_config() -> &'static ReportConfig {
    static CFG: OnceLock<ReportConfig> = OnceLock::new();
    CFG.get_or_init(|| {
        let min_us = std::env::var("ZELDA_GPU_PASS_TIMING_MIN_US")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(1_500);
        let min_batch = std::env::var("ZELDA_GPU_PASS_TIMING_MIN_BATCH")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let max_prints = std::env::var("ZELDA_GPU_PASS_TIMING_MAX")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(32);
        ReportConfig {
            min_ns: min_us.saturating_mul(1_000),
            min_batch,
            max_prints,
        }
    })
}

struct SpanRecord {
    kind: &'static str,
    label: String,
    draws: u32,
    start_q: u32,
    end_q: u32,
}

pub(crate) struct PassTimings {
    renderer: native_vk::graphics::RetainedDevice,
    pool: vk::QueryPool,
    used_queries: u32,
    mask: u64,
    period: f64,
    spans: Vec<SpanRecord>,
    last_use: AtomicU64,
}

impl Drop for PassTimings {
    fn drop(&mut self) {
        unsafe {
            self.renderer.device().destroy_query_pool(self.pool, None);
        }
    }
}

impl PassTimings {
    pub(crate) fn mark_submitted(&self, value: u64) {
        self.last_use.store(value, Ordering::Release);
    }

    pub(crate) fn last_use(&self) -> u64 {
        self.last_use.load(Ordering::Acquire)
    }
}

struct OpenRp {
    start_q: u32,
    end_q: u32,
    target: String,
    draws: u32,
    first_fp: Option<[u8; 8]>,
    freq: [([u8; 8], u32); 8],
    freq_len: usize,
}

impl OpenRp {
    fn record_draw(&mut self, fp: Option<[u8; 8]>) {
        self.draws += 1;
        let Some(fp) = fp else {
            return;
        };
        if self.first_fp.is_none() {
            self.first_fp = Some(fp);
        }
        for (seen, count) in &mut self.freq[..self.freq_len] {
            if *seen == fp {
                *count += 1;
                return;
            }
        }
        if self.freq_len < self.freq.len() {
            self.freq[self.freq_len] = (fp, 1);
            self.freq_len += 1;
        }
    }

    fn dominant_fp(&self) -> Option<[u8; 8]> {
        self.freq[..self.freq_len]
            .iter()
            .max_by_key(|(_, count)| *count)
            .map(|(fp, _)| *fp)
            .or(self.first_fp)
    }
}

pub(super) struct PassTimingRecorder {
    renderer: native_vk::graphics::RetainedDevice,
    pool: vk::QueryPool,
    next_query: u32,
    mask: u64,
    period: f64,
    spans: Vec<SpanRecord>,
    open_rp: Option<OpenRp>,
    reset_recorded: std::cell::Cell<bool>,
}

impl Drop for PassTimingRecorder {
    fn drop(&mut self) {
        if self.pool != vk::QueryPool::null() {
            unsafe {
                self.renderer.device().destroy_query_pool(self.pool, None);
            }
        }
    }
}

impl PassTimingRecorder {
    pub(super) fn new(ctx: &Context) -> Result<Option<Self>, Error> {
        let bits = ctx.caps.timestamp_bits;
        let period = f64::from(ctx.caps.limits.timestamp_period);
        if !(1..=64).contains(&bits) || !period.is_finite() || period <= 0.0 {
            return Ok(None);
        }
        let pool = unsafe {
            ctx.vk.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(MAX_QUERIES),
                None,
            )
        }?;
        Ok(Some(Self {
            renderer: ctx.renderer.clone(),
            pool,
            next_query: 0,
            mask: u64::MAX >> (64 - bits),
            period,
            spans: Vec::with_capacity(64),
            open_rp: None,
            reset_recorded: std::cell::Cell::new(false),
        }))
    }

    /// Reset the entire bounded query pool once at the start of the first CB
    /// segment, strictly outside any render pass.
    pub(super) fn reset(&self, ctx: &Context, cmd: vk::CommandBuffer) {
        self.reset_recorded.set(true);
        unsafe {
            ctx.vk.cmd_reset_query_pool(cmd, self.pool, 0, MAX_QUERIES);
        }
    }

    fn alloc_pair(&mut self) -> Option<(u32, u32)> {
        if self.next_query + 2 > MAX_QUERIES {
            return None;
        }
        let start = self.next_query;
        self.next_query += 2;
        Some((start, start + 1))
    }

    /// Bracket the start of a dynamic render pass (called strictly BEFORE
    /// `vkCmdBeginRendering`, outside any active render pass).
    pub(super) fn begin_rp(&mut self, ctx: &Context, cmd: vk::CommandBuffer, draw: &Draw) {
        debug_assert!(self.open_rp.is_none());
        let Some((start_q, end_q)) = self.alloc_pair() else {
            return;
        };
        unsafe {
            ctx.vk.cmd_write_timestamp2(
                cmd,
                vk::PipelineStageFlags2::ALL_COMMANDS,
                self.pool,
                start_q,
            );
        }
        self.open_rp = Some(OpenRp {
            start_q,
            end_q,
            target: format_draw_target(draw),
            draws: 0,
            first_fp: None,
            freq: [([0; 8], 0); 8],
            freq_len: 0,
        });
    }

    pub(super) fn record_rp_draw(&mut self, launch: &Launch) {
        if let Some(rp) = &mut self.open_rp {
            rp.record_draw(launch.graphics_fingerprint());
        }
    }

    /// Bracket the end of a dynamic render pass (called strictly AFTER
    /// `vkCmdEndRendering`, outside any active render pass).
    pub(super) fn end_rp(&mut self, ctx: &Context, cmd: vk::CommandBuffer) {
        let Some(rp) = self.open_rp.take() else {
            return;
        };
        unsafe {
            ctx.vk.cmd_write_timestamp2(
                cmd,
                vk::PipelineStageFlags2::ALL_COMMANDS,
                self.pool,
                rp.end_q,
            );
        }
        let fp = rp.dominant_fp();
        let mut label = rp.target;
        label.push(':');
        append_hex8(&mut label, fp);
        self.spans.push(SpanRecord {
            kind: "rp",
            label,
            draws: rp.draws,
            start_q: rp.start_q,
            end_q: rp.end_q,
        });
    }

    /// Bracket any non-RP operation (compute, TileTransfer, CopyImage, Scene,
    /// retained draw island). Caller must be outside any active render pass.
    pub(super) fn begin_op(&mut self, ctx: &Context, cmd: vk::CommandBuffer) -> Option<u32> {
        let (start_q, _) = self.alloc_pair()?;
        unsafe {
            ctx.vk.cmd_write_timestamp2(
                cmd,
                vk::PipelineStageFlags2::ALL_COMMANDS,
                self.pool,
                start_q,
            );
        }
        Some(start_q)
    }

    pub(super) fn end_op(
        &mut self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        start_q: u32,
        kind: &'static str,
        label: String,
        draws: u32,
    ) {
        let end_q = start_q + 1;
        unsafe {
            ctx.vk.cmd_write_timestamp2(
                cmd,
                vk::PipelineStageFlags2::ALL_COMMANDS,
                self.pool,
                end_q,
            );
        }
        self.spans.push(SpanRecord {
            kind,
            label,
            draws,
            start_q,
            end_q,
        });
    }

    pub(super) fn finish(mut self) -> Option<Arc<PassTimings>> {
        if self.spans.is_empty() && !self.reset_recorded.get() {
            return None;
        }
        let pool = self.pool;
        self.pool = vk::QueryPool::null();
        Some(Arc::new(PassTimings {
            renderer: self.renderer.clone(),
            pool,
            used_queries: self.next_query,
            mask: self.mask,
            period: self.period,
            spans: std::mem::take(&mut self.spans),
            last_use: AtomicU64::new(0),
        }))
    }
}

pub(super) fn format_compute_label(launch: &Launch) -> String {
    let mut out = String::with_capacity(32);
    if let Some((fp, groups)) = launch.compute_trace_info() {
        append_hex8(&mut out, fp.map(|h| h[..8].try_into().unwrap()));
        match groups {
            Some([x, y, z]) => {
                let _ = write!(out, ":{x}x{y}x{z}");
            }
            None => out.push_str(":ind"),
        }
    } else {
        out.push_str("unknown");
    }
    out
}

pub(super) fn format_draw_target(draw: &Draw) -> String {
    let w = draw.area.extent.width;
    let h = draw.area.extent.height;
    let primary_fmt = draw
        .colors
        .iter()
        .flatten()
        .next()
        .or(draw.depth.as_ref())
        .or(draw.stencil.as_ref())
        .map(|v| v.info().format);
    let n_color = draw.colors.iter().flatten().count();
    let has_ds = draw.depth.is_some() || draw.stencil.is_some();
    match primary_fmt {
        Some(fmt) => format!(
            "{w}x{h}:{fmt:?}:c{n_color}{}",
            if has_ds { "d" } else { "" }
        ),
        None => format!("{w}x{h}:none"),
    }
}

pub(super) fn append_hex8(out: &mut String, fp: Option<[u8; 8]>) {
    if let Some(bytes) = fp {
        for b in bytes {
            let _ = write!(out, "{b:02x}");
        }
    } else {
        out.push_str("nohash");
    }
}

pub(crate) fn maybe_report_batch(batch: u64, total_gpu_ns: u64, timings: &[Arc<PassTimings>]) {
    static PRINTED: AtomicUsize = AtomicUsize::new(0);
    if timings.is_empty() {
        return;
    }
    let cfg = report_config();
    if total_gpu_ns <= cfg.min_ns || batch < cfg.min_batch {
        return;
    }
    let prev = PRINTED.try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
        (n < cfg.max_prints).then_some(n + 1)
    });
    if prev.is_err() {
        return;
    }

    let mut rows: Vec<(&'static str, &str, u32, f64)> = Vec::new();
    let mut raw = Vec::<u64>::new();
    for pt in timings {
        if pt.used_queries == 0 || pt.spans.is_empty() {
            continue;
        }
        raw.resize(pt.used_queries as usize, 0);
        let ok = unsafe {
            pt.renderer.device().get_query_pool_results(
                pt.pool,
                0,
                &mut raw,
                vk::QueryResultFlags::TYPE_64,
            )
        };
        if ok.is_err() {
            continue;
        }
        for span in &pt.spans {
            let t0 = raw[span.start_q as usize] & pt.mask;
            let t1 = raw[span.end_q as usize] & pt.mask;
            let ms = ((t1.wrapping_sub(t0) & pt.mask) as f64 * pt.period) / 1e6;
            rows.push((span.kind, &span.label, span.draws, ms));
        }
    }
    rows.sort_unstable_by(|a, b| b.3.total_cmp(&a.3));
    let total_ms = total_gpu_ns as f64 / 1e6;
    let mut line = String::with_capacity(512);
    let _ = write!(
        line,
        "nvn.gpu_pass_timing batch={batch} total_ms={total_ms:.2} top=["
    );
    for (idx, (kind, label, draws, ms)) in rows.iter().take(TOP_SPANS_PRINTED).enumerate() {
        if idx != 0 {
            line.push_str(", ");
        }
        let _ = write!(line, "({kind}, {label}, {draws}, {ms:.3})");
    }
    line.push(']');
    eprintln!("{line}");
}
