//! Resource construction and command preparation share narrow allocation and
//! mapping capabilities, independently of the queue's submission owner.
use crate::{
    Error,
    context::Context,
    fault::Bank,
    map::{Epoch, Maps},
};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
};

mod data;
mod mappings;
pub use mappings::BindingCoverage;
mod recording;
mod sealing;
pub use sealing::Sealing;

/// Cloneable preparation capability. Every clone uses the same arenas and
/// helper caches. Only `Device` changes mappings or accepts guest queue work.
#[derive(Clone)]
pub struct Preparation(pub(crate) Arc<Shared>, pub(crate) Maps);

pub(crate) struct Shared {
    pub ctx: Arc<Context>,
    _launch_cache: Arc<crate::execute::plan::Cache>,
    pub mappings: Epoch,
    pub barrier: Mutex<Option<crate::Program>>,
    pub scoped_barriers: Mutex<std::collections::VecDeque<(crate::Barrier, crate::Program)>>,
    pub uploads: crate::upload_arena::Uploads,
    pub shader_data: Arc<crate::upload_arena::Uploads>,
    pub publications: Arc<crate::publication::Store>,
    pub fault: Arc<Bank>,
    pub null_pipeline: Mutex<Option<crate::Pipeline>>,
    pub samplers: Mutex<crate::descriptor::sampler::Cache>,
    pub rates: Mutex<crate::rate::Rates>,
    pub tiling: crate::tiling::Cache,
    pub seeds: crate::device::texture_producer::Seeds,
    pub astc: crate::astc::Decoder,
    pub clock: OnceLock<Arc<crate::timestamp::Engine>>,
    window_extent: AtomicU64,
}

impl Preparation {
    pub(crate) fn new(
        ctx: Arc<Context>,
        maps: Maps,
        graphics: Arc<crate::timeline::Timeline>,
    ) -> Result<Self, Error> {
        let fault = Bank::new(&ctx)?;
        let seeds = crate::device::texture_producer::Seeds::new(&ctx, graphics)?;
        let launch_cache = Arc::<crate::execute::plan::Cache>::default();
        let _ = ctx.launch_cache.set(Arc::downgrade(&launch_cache));
        Ok(Self(
            Arc::new(Shared {
                ctx,
                _launch_cache: launch_cache,
                mappings: maps.epoch.clone(),
                barrier: Default::default(),
                scoped_barriers: Default::default(),
                fault,
                uploads: Default::default(),
                shader_data: Arc::new(crate::upload_arena::Uploads::shader_data()),
                publications: Default::default(),
                null_pipeline: Default::default(),
                samplers: Default::default(),
                rates: Default::default(),
                tiling: Default::default(),
                seeds,
                astc: Default::default(),
                clock: Default::default(),
                window_extent: Default::default(),
            }),
            maps,
        ))
    }

    /// Capture the mapping row owner without copying it or its witnesses.
    pub fn admit_mappings(&self) -> Result<Self, Error> {
        Ok(Self(self.0.clone(), self.1.admit()?))
    }

    pub fn caps(&self) -> &crate::GpuCaps {
        &self.0.ctx.caps
    }

    /// Read-only invalidation receipt. This does not grant address resolution.
    pub fn mapping_revision(&self) -> u64 {
        self.0.mappings.revision()
    }

    pub(crate) fn context(&self) -> &Arc<Context> {
        &self.0.ctx
    }

    pub(crate) fn set_window_extent(&self, extent: [u32; 2]) {
        self.0.window_extent.store(
            u64::from(extent[0]) | (u64::from(extent[1]) << 32),
            Ordering::Release,
        );
    }

    pub(crate) fn window_extent(&self) -> Option<[u32; 2]> {
        self.0.window_extent()
    }

    pub fn scene_window_trace_enabled(&self) -> bool {
        self.window_extent().is_some()
    }

    pub fn scene_window_trace_candidate(&self, surface: &crate::Surface) -> bool {
        self.window_extent()
            .is_some_and(|extent| crate::program::window_trace::candidate(surface, extent))
    }
}

impl Shared {
    fn window_extent(&self) -> Option<[u32; 2]> {
        let packed = self.window_extent.load(Ordering::Acquire);
        (packed != 0).then_some([packed as u32, (packed >> 32) as u32])
    }
}
