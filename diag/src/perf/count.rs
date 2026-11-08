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

const _: () = assert!(CountKind::ALL.len() == COUNT_KINDS);
const _: () = assert!(CountKind::WritebacksSkipped as usize + 1 == COUNT_KINDS);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discriminants_follow_host_h() {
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
}
