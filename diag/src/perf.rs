//! Frame timing and the in-launch A/B knob vocabulary from `runtime/perf.c`.
//!
//! Wait and count discriminants follow `PERF_*` and `PERF_CNT_*` in `runtime/host.h`.
//! This module does not read a clock or write a log.

use crate::{Error, HostNanos, PresentFrame};

/// `PERF_N` in `runtime/host.h`.
pub const WAIT_KINDS: usize = 7;

/// Render-thread wait kind, in `PERF_PACE` .. `PERF_ASTC` order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum WaitKind {
    /// `PERF_PACE`
    Pace = 0,
    /// `PERF_FENCE`
    Fence = 1,
    /// `PERF_DRAIN`
    Drain = 2,
    /// `PERF_PIPE`
    Pipeline = 3,
    /// `PERF_XLATE`
    Translate = 4,
    /// `PERF_TEX`
    Texture = 5,
    /// `PERF_ASTC`
    Astc = 6,
}

impl WaitKind {
    pub const ALL: [Self; WAIT_KINDS] = [
        Self::Pace,
        Self::Fence,
        Self::Drain,
        Self::Pipeline,
        Self::Translate,
        Self::Texture,
        Self::Astc,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }
}

/// `PERF_CNT_N` in `runtime/host.h`.
pub const COUNT_KINDS: usize = 12;

/// Event counter, in `PERF_CNT_PIPE_ASYNC` .. `PERF_CNT_WB_SKIP` order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum CountKind {
    /// `PERF_CNT_PIPE_ASYNC`: pipelines finished by background workers.
    PipelineBackgroundFinished = 0,
    /// `PERF_CNT_PIPE_SKIP`: draws skipped while a pipeline is pending.
    DrawsSkippedPendingPipeline = 1,
    /// `PERF_CNT_TEX_UP`: first uploads.
    TextureUploads = 2,
    /// `PERF_CNT_TEX_REUP`: uploads after a CPU write.
    TextureReuploads = 3,
    /// `PERF_CNT_SHADER_SKIP`: draws skipped while a shader translates.
    DrawsSkippedPendingShader = 4,
    /// `PERF_CNT_PIPE_WAIT`: draws that waited for a pending pipeline.
    DrawsWaitedPipeline = 5,
    /// `PERF_CNT_ONESHOT_WAIT`: one-shot target draws that waited.
    DrawsOneshotWaited = 6,
    /// `PERF_CNT_PIPE_BUILT`: pipelines created on any thread.
    PipelinesCreated = 7,
    /// `PERF_CNT_TEX_NEW`: texture images created.
    TexturesCreated = 8,
    /// `PERF_CNT_TEX_ALIAS`: image created where another live descriptor starts.
    TextureAliases = 9,
    /// `PERF_CNT_WB`: write-backs done.
    WritebacksDone = 10,
    /// `PERF_CNT_WB_SKIP`: write-backs skipped because the CPU rewrote storage.
    WritebacksSkipped = 11,
}

impl CountKind {
    pub const ALL: [Self; COUNT_KINDS] = [
        Self::PipelineBackgroundFinished,
        Self::DrawsSkippedPendingPipeline,
        Self::TextureUploads,
        Self::TextureReuploads,
        Self::DrawsSkippedPendingShader,
        Self::DrawsWaitedPipeline,
        Self::DrawsOneshotWaited,
        Self::PipelinesCreated,
        Self::TexturesCreated,
        Self::TextureAliases,
        Self::WritebacksDone,
        Self::WritebacksSkipped,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Running `PERF_CNT_*` totals. The flight recorder takes differences of these.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct PerfCounts {
    pipeline_background_finished: u64,
    draws_skipped_pending_pipeline: u64,
    texture_uploads: u64,
    texture_reuploads: u64,
    draws_skipped_pending_shader: u64,
    draws_waited_pipeline: u64,
    draws_oneshot_waited: u64,
    pipelines_created: u64,
    textures_created: u64,
    texture_aliases: u64,
    writebacks_done: u64,
    writebacks_skipped: u64,
}

impl PerfCounts {
    pub const fn new() -> Self {
        Self {
            pipeline_background_finished: 0,
            draws_skipped_pending_pipeline: 0,
            texture_uploads: 0,
            texture_reuploads: 0,
            draws_skipped_pending_shader: 0,
            draws_waited_pipeline: 0,
            draws_oneshot_waited: 0,
            pipelines_created: 0,
            textures_created: 0,
            texture_aliases: 0,
            writebacks_done: 0,
            writebacks_skipped: 0,
        }
    }

    pub const fn get(self, kind: CountKind) -> u64 {
        match kind {
            CountKind::PipelineBackgroundFinished => self.pipeline_background_finished,
            CountKind::DrawsSkippedPendingPipeline => self.draws_skipped_pending_pipeline,
            CountKind::TextureUploads => self.texture_uploads,
            CountKind::TextureReuploads => self.texture_reuploads,
            CountKind::DrawsSkippedPendingShader => self.draws_skipped_pending_shader,
            CountKind::DrawsWaitedPipeline => self.draws_waited_pipeline,
            CountKind::DrawsOneshotWaited => self.draws_oneshot_waited,
            CountKind::PipelinesCreated => self.pipelines_created,
            CountKind::TexturesCreated => self.textures_created,
            CountKind::TextureAliases => self.texture_aliases,
            CountKind::WritebacksDone => self.writebacks_done,
            CountKind::WritebacksSkipped => self.writebacks_skipped,
        }
    }

    pub const fn set(mut self, kind: CountKind, value: u64) -> Self {
        match kind {
            CountKind::PipelineBackgroundFinished => self.pipeline_background_finished = value,
            CountKind::DrawsSkippedPendingPipeline => self.draws_skipped_pending_pipeline = value,
            CountKind::TextureUploads => self.texture_uploads = value,
            CountKind::TextureReuploads => self.texture_reuploads = value,
            CountKind::DrawsSkippedPendingShader => self.draws_skipped_pending_shader = value,
            CountKind::DrawsWaitedPipeline => self.draws_waited_pipeline = value,
            CountKind::DrawsOneshotWaited => self.draws_oneshot_waited = value,
            CountKind::PipelinesCreated => self.pipelines_created = value,
            CountKind::TexturesCreated => self.textures_created = value,
            CountKind::TextureAliases => self.texture_aliases = value,
            CountKind::WritebacksDone => self.writebacks_done = value,
            CountKind::WritebacksSkipped => self.writebacks_skipped = value,
        }
        self
    }
}

/// Performance overlay mode: off, frames per second, or the full counter overlay.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Overlay {
    Off,
    Fps,
    Full,
}

/// One presented frame's interval and the render thread's waits inside it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct FrameWaits {
    pub frame: PresentFrame,
    pub interval: HostNanos,
    pub waits: [HostNanos; WAIT_KINDS],
    pub replay: HostNanos,
}

/// How many of the worst frames a summary keeps (`FT_WORST` in `runtime/perf.c`).
pub const WORST_FRAMES: usize = 5;

/// Published frame-time summary for one period. Collection is not wired.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct FrameSummary {
    pub frames: u64,
    pub mean_interval: HostNanos,
    pub low_1pct: HostNanos,
    pub over_25ms: u64,
    pub over_50ms: u64,
    pub over_100ms: u64,
    pub worst: [Option<FrameWaits>; WORST_FRAMES],
}

/// World-clock A/B block. `rt_ab` is 1 on B and 0 on A.
///
/// Blocks repeat A, B, B, A. Before the world clock starts, the C helper reports A.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AbBlock {
    A,
    B,
}

impl AbBlock {
    pub const CYCLE: [Self; 4] = [Self::A, Self::B, Self::B, Self::A];

    pub const fn from_cycle_index(index: u64) -> Self {
        Self::CYCLE[(index % 4) as usize]
    }
}

/// `rt_knob`: off, on, or follow the B blocks.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Knob {
    Off,
    On,
    /// On only while the world clock is in [`AbBlock::B`].
    FollowAb,
}

impl Knob {
    /// `RT_KNOB_ON`: off stays off, on stays on, follow-ab tracks B.
    pub const fn enabled(self, block: AbBlock) -> bool {
        match self {
            Self::Off => false,
            Self::On => true,
            Self::FollowAb => matches!(block, AbBlock::B),
        }
    }
}

/// Overlay selection. Wait and present accounting are not wired.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Timing {
    overlay: Overlay,
}

impl Timing {
    pub const fn new(overlay: Overlay) -> Self {
        Self { overlay }
    }

    pub const fn overlay(self) -> Overlay {
        self.overlay
    }

    pub const fn add_wait(self, kind: WaitKind, elapsed: HostNanos) -> Result<Self, Error> {
        let _sample = (self.overlay, kind, elapsed);
        Err(Error::Unimplemented)
    }

    pub const fn add_count(self, kind: CountKind) -> Result<Self, Error> {
        let _sample = (self.overlay, kind);
        Err(Error::Unimplemented)
    }

    pub const fn note_present(self, sample: FrameWaits) -> Result<Self, Error> {
        let _sample = (self.overlay, sample);
        Err(Error::Unimplemented)
    }

    pub const fn summary(self) -> Result<FrameSummary, Error> {
        let _overlay = self.overlay;
        Err(Error::Unimplemented)
    }
}

const _: () = assert!(WaitKind::ALL.len() == WAIT_KINDS);
const _: () = assert!(WaitKind::Astc as usize + 1 == WAIT_KINDS);
const _: () = assert!(CountKind::ALL.len() == COUNT_KINDS);
const _: () = assert!(CountKind::WritebacksSkipped as usize + 1 == COUNT_KINDS);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discriminants_follow_host_h() {
        assert_eq!(WaitKind::Pace as u8, 0);
        assert_eq!(WaitKind::Fence as u8, 1);
        assert_eq!(WaitKind::Drain as u8, 2);
        assert_eq!(WaitKind::Pipeline as u8, 3);
        assert_eq!(WaitKind::Translate as u8, 4);
        assert_eq!(WaitKind::Texture as u8, 5);
        assert_eq!(WaitKind::Astc as u8, 6);
        assert_eq!(CountKind::PipelineBackgroundFinished as u8, 0);
        assert_eq!(CountKind::DrawsSkippedPendingPipeline as u8, 1);
        assert_eq!(CountKind::TextureUploads as u8, 2);
        assert_eq!(CountKind::TextureReuploads as u8, 3);
        assert_eq!(CountKind::DrawsSkippedPendingShader as u8, 4);
        assert_eq!(CountKind::DrawsWaitedPipeline as u8, 5);
        assert_eq!(CountKind::DrawsOneshotWaited as u8, 6);
        assert_eq!(CountKind::PipelinesCreated as u8, 7);
        assert_eq!(CountKind::TexturesCreated as u8, 8);
        assert_eq!(CountKind::TextureAliases as u8, 9);
        assert_eq!(CountKind::WritebacksDone as u8, 10);
        assert_eq!(CountKind::WritebacksSkipped as u8, 11);
    }

    #[test]
    fn set_writes_only_the_named_counter() {
        let counts = PerfCounts::new()
            .set(CountKind::TextureUploads, 4)
            .set(CountKind::WritebacksSkipped, 9);
        assert_eq!(counts.get(CountKind::TextureUploads), 4);
        assert_eq!(counts.get(CountKind::WritebacksSkipped), 9);
        assert_eq!(counts.get(CountKind::TextureReuploads), 0);
    }

    #[test]
    fn ab_cycle_is_a_b_b_a_and_follow_ab_tracks_b() {
        assert_eq!(
            [
                AbBlock::from_cycle_index(0),
                AbBlock::from_cycle_index(1),
                AbBlock::from_cycle_index(2),
                AbBlock::from_cycle_index(3),
                AbBlock::from_cycle_index(4),
            ],
            [AbBlock::A, AbBlock::B, AbBlock::B, AbBlock::A, AbBlock::A]
        );
        assert!(!Knob::Off.enabled(AbBlock::B));
        assert!(Knob::On.enabled(AbBlock::A));
        assert!(!Knob::FollowAb.enabled(AbBlock::A));
        assert!(Knob::FollowAb.enabled(AbBlock::B));
    }
}
