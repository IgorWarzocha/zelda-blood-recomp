//! Single-pass direct Vulkan command buffer recorder.
use super::{
    barriers::DirectBarriers,
    queries::{DirectQueries, SamplePolicy},
};
use crate::{
    Barrier, Draw, DrawArgs, Error, PhysicalSlice, Pipeline, Preparation, Samples, ShaderPacket,
    Surface, TextureRegion, TextureRegionUpload, TextureView,
    allocation::{Buffer, Span},
    clear::{Clear, TextureClear},
    color_clear::ColorMask,
    context::Context,
    descriptor::Bound,
    device::texture_lane::{AcquiredSeed, claim_seed},
    draw::{AttachmentClears, DynamicStateCache, RenderTargets},
    event,
    hazards::Scope,
    output::{AttachmentSlot, AttachmentStores},
    predicate::{self, Gate},
    region::TransferRegions,
    scene::SceneOp,
    stencil_clear::StencilMask,
    texture::aspects,
    texture_copy::{CopyBufferOp, ImageCopy, ImageReplica},
    tiling::{AliasOp, Transfer},
    timestamp,
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use smallvec::SmallVec;
use std::sync::Arc;

/// Owned resources retained alongside the active CB until physical completion
/// (dropped strictly AFTER `vkResetCommandBuffer`).
pub(crate) struct BatchRetained {
    pipelines: Vec<Pipeline>,
    pipeline_ptrs: SmallVec<[usize; 64]>,
    bounds: Vec<Arc<Bound>>,
    bound_ptrs: SmallVec<[usize; 16]>,
    pub(crate) initials: Vec<crate::texture::initial::Initial>,
    pub(crate) surfaces: Vec<Surface>,
    pub(crate) write_surfaces: Vec<Surface>,
    pub(crate) cleared_surfaces: Vec<Surface>,
    pub(crate) retired_images: Vec<crate::surface::Image>,
    pub(crate) scene_ops: Vec<SceneOp>,
    views: Vec<TextureView>,
    rates: Vec<crate::RateBinding>,
    astc_decodes: Vec<crate::astc::Decode>,
    astc_reads: Vec<crate::astc::Read>,
    tiling_transfers: Vec<crate::tiling::Transfer>,
    color_masks: Vec<ColorMask>,
    stencil_masks: Vec<StencilMask>,
    slices: Vec<PhysicalSlice>,
    pub(crate) buffers: Vec<Arc<Buffer>>,
    buffer_ptrs: SmallVec<[usize; 32]>,
    recent_buf_ptrs: [usize; 64],
    pub(crate) query_pages: Vec<Arc<super::queries::Page>>,
    predicate_engines: SmallVec<[Arc<predicate::Engine>; 1]>,
    raster_values: Vec<crate::RasterValues>,
    vertex_inputs: Vec<Arc<crate::VertexInput>>,
    vi_ptrs: SmallVec<[usize; 32]>,
    readback_leases: Vec<crate::readback::Slice>,
}

impl Default for BatchRetained {
    fn default() -> Self {
        Self {
            pipelines: Vec::new(),
            pipeline_ptrs: SmallVec::new(),
            bounds: Vec::new(),
            bound_ptrs: SmallVec::new(),
            initials: Vec::new(),
            surfaces: Vec::new(),
            write_surfaces: Vec::new(),
            cleared_surfaces: Vec::new(),
            retired_images: Vec::new(),
            scene_ops: Vec::new(),
            views: Vec::new(),
            rates: Vec::new(),
            astc_decodes: Vec::new(),
            astc_reads: Vec::new(),
            tiling_transfers: Vec::new(),
            color_masks: Vec::new(),
            stencil_masks: Vec::new(),
            slices: Vec::new(),
            buffers: Vec::new(),
            buffer_ptrs: SmallVec::new(),
            recent_buf_ptrs: [0; 64],
            query_pages: Vec::new(),
            predicate_engines: SmallVec::new(),
            raster_values: Vec::new(),
            vertex_inputs: Vec::new(),
            vi_ptrs: SmallVec::new(),
            readback_leases: Vec::new(),
        }
    }
}

impl BatchRetained {
    pub(crate) fn clear(&mut self) {
        self.pipelines.clear();
        self.pipeline_ptrs.clear();
        self.bounds.clear();
        self.bound_ptrs.clear();
        self.surfaces.clear();
        self.write_surfaces.clear();
        self.cleared_surfaces.clear();
        self.retired_images.clear();
        self.scene_ops.clear();
        self.views.clear();
        self.rates.clear();
        self.astc_decodes.clear();
        self.astc_reads.clear();
        self.tiling_transfers.clear();
        self.color_masks.clear();
        self.stencil_masks.clear();
        self.slices.clear();
        self.buffers.clear();
        self.buffer_ptrs.clear();
        self.recent_buf_ptrs.fill(0);
        self.initials.clear();
        self.query_pages.clear();
        self.predicate_engines.clear();
        self.raster_values.clear();
        self.vertex_inputs.clear();
        self.vi_ptrs.clear();
        self.readback_leases.clear();
    }

    #[inline]
    pub(crate) fn retain_buffer(&mut self, buf: &Arc<Buffer>) {
        let ptr = Arc::as_ptr(buf) as usize;
        let slot = ((ptr >> 6) ^ (ptr >> 12)) & 63;
        if self.recent_buf_ptrs[slot] == ptr {
            return;
        }
        self.recent_buf_ptrs[slot] = ptr;
        if self.buffer_ptrs.contains(&ptr) {
            return;
        }
        self.buffer_ptrs.push(ptr);
        self.buffers.push(buf.clone());
    }

    #[inline]
    pub(crate) fn retain_slice_buffer(&mut self, slice: &PhysicalSlice) {
        self.retain_buffer(&slice.span.buffer);
    }

    #[inline]
    pub(crate) fn retain_pipeline(&mut self, p: &Pipeline) {
        let ptr = Arc::as_ptr(&p.0) as usize;
        if !self.pipeline_ptrs.contains(&ptr) {
            self.pipeline_ptrs.push(ptr);
            self.pipelines.push(p.clone());
        }
    }

    #[inline]
    pub(crate) fn retain_vertex_input(&mut self, vi: &Arc<crate::VertexInput>) {
        let ptr = Arc::as_ptr(vi) as usize;
        if !self.vi_ptrs.contains(&ptr) {
            self.vi_ptrs.push(ptr);
            self.vertex_inputs.push(vi.clone());
        }
    }

    #[inline]
    fn retain_predicate_engine(&mut self, engine: &Arc<predicate::Engine>) {
        if !self
            .predicate_engines
            .iter()
            .any(|e| Arc::ptr_eq(e, engine))
        {
            self.predicate_engines.push(engine.clone());
        }
    }

    #[inline]
    pub(crate) fn retain_bound(&mut self, b: Arc<Bound>) {
        let ptr = Arc::as_ptr(&b) as usize;
        if !self.bound_ptrs.contains(&ptr) {
            self.bound_ptrs.push(ptr);
            self.bounds.push(b);
        }
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct DirectStats {
    pub draws: u32,
    pub dispatches: u32,
    pub rps_opened: u32,
    pub end_rp_target: u32,
    pub end_rp_store: u32,
    pub end_rp_buf_barrier: u32,
    pub end_rp_sampled_flush: u32,
    pub end_rp_transfer_flush: u32,
    pub end_rp_compare: u32,
    pub end_rp_upload: u32,
    pub end_rp_patch: u32,
    pub end_rp_query_flush: u32,
    pub end_rp_barrier: u32,
    pub end_rp_alias: u32,
    pub end_rp_seed: u32,
    pub end_rp_storage: u32,
    pub end_rp_dispatch: u32,
    pub end_rp_clear_texture: u32,
    pub end_rp_clear_attachment: u32,
    pub end_rp_clear_masked: u32,
    pub end_rp_copy_buffer: u32,
    pub end_rp_clear_buffer: u32,
    pub end_rp_copy_texture: u32,
    pub end_rp_upload_texture: u32,
    pub end_rp_event: u32,
    pub end_rp_scene: u32,
    pub end_rp_readback: u32,
    pub compare_batches: u32,
    pub compare_items: u32,
    pub rate_converts: u32,
    pub rate_reopens: u32,
    pub query_flushes: u32,
    pub alias_copies: u32,
    pub alias_tiled: u32,
    pub nvn_barriers_emitted: u32,
    pub sampled_flushes_emitted: u32,
    pub sample_skip: u32,
    pub sample_precise: u32,
    pub clears_folded: u32,
}

pub(crate) struct PendingClear {
    pub(crate) op: Clear,
}

pub(crate) struct ActiveRenderPass {
    pub(crate) targets: RenderTargets,
    pub(crate) stores: AttachmentStores,
    pub(crate) written: SmallVec<[super::barriers::RpWrittenAttachment; 10]>,
}

impl ActiveRenderPass {
    pub(crate) fn note_written(&mut self, item: super::barriers::RpWrittenAttachment) {
        if let Some(existing) = self.written.iter_mut().find(|w| w.0 == item.0) {
            existing.2 |= item.2;
            existing.3 |= item.3;
        } else {
            self.written.push(item);
        }
    }
}

pub struct DirectRecorder<'a> {
    pub(crate) ctx: &'a Arc<Context>,
    pub(crate) preparation: &'a Preparation,
    pub(crate) cmd: vk::CommandBuffer,
    pub(crate) barriers: &'a mut DirectBarriers,
    pub(crate) queries: &'a mut DirectQueries,
    pub(crate) state: &'a mut DynamicStateCache,
    pub(crate) resident_heap_bound: &'a mut Option<usize>,
    pub(crate) retained: &'a mut BatchRetained,
    retiring_images: &'a mut Vec<crate::surface::Image>,
    pub(crate) pending_waits: &'a mut Vec<(vk::Semaphore, u64, P)>,
    pub(crate) has_scene: &'a mut bool,
    pub(crate) rp: &'a mut Option<ActiveRenderPass>,
    pub(crate) last_targets: &'a mut Option<RenderTargets>,
    pub(crate) last_rate: &'a mut Option<(crate::RateBinding, vk::Rect2D)>,
    pub(crate) active_samples: &'a mut Option<Samples>,
    pub(crate) active_predicate: &'a mut Option<Arc<Gate>>,
    pub(crate) pending_clears: &'a mut SmallVec<[PendingClear; 4]>,
    pub(crate) stats: &'a mut DirectStats,
    events: Option<&'a Arc<event::Engine>>,
    timestamp_engine: Option<&'a Arc<timestamp::Engine>>,
}

impl<'a> DirectRecorder<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        ctx: &'a Arc<Context>,
        preparation: &'a Preparation,
        cmd: vk::CommandBuffer,
        barriers: &'a mut DirectBarriers,
        queries: &'a mut DirectQueries,
        state: &'a mut DynamicStateCache,
        resident_heap_bound: &'a mut Option<usize>,
        retained: &'a mut BatchRetained,
        retiring_images: &'a mut Vec<crate::surface::Image>,
        pending_waits: &'a mut Vec<(vk::Semaphore, u64, P)>,
        has_scene: &'a mut bool,
        rp: &'a mut Option<ActiveRenderPass>,
        last_targets: &'a mut Option<RenderTargets>,
        last_rate: &'a mut Option<(crate::RateBinding, vk::Rect2D)>,
        active_samples: &'a mut Option<Samples>,
        active_predicate: &'a mut Option<Arc<Gate>>,
        pending_clears: &'a mut SmallVec<[PendingClear; 4]>,
        stats: &'a mut DirectStats,
        events: Option<&'a Arc<event::Engine>>,
        timestamp_engine: Option<&'a Arc<timestamp::Engine>>,
    ) -> Self {
        Self {
            ctx,
            preparation,
            cmd,
            barriers,
            queries,
            state,
            resident_heap_bound,
            retained,
            retiring_images,
            pending_waits,
            has_scene,
            rp,
            last_targets,
            last_rate,
            active_samples,
            active_predicate,
            pending_clears,
            stats,
            events,
            timestamp_engine,
        }
    }

    pub(crate) fn flush_pending_clears(&mut self) {
        if self.pending_clears.is_empty() {
            return;
        }
        let clears = std::mem::take(self.pending_clears);
        self.emit_standalone_clears(clears);
    }

    fn emit_standalone_clears(&mut self, clears: SmallVec<[PendingClear; 4]>) {
        for pc in clears {
            if self.barriers.flush_all_pending_order(self.cmd, false) {
                self.stats.nvn_barriers_emitted += 1;
            }
            self.acquire_seed(pc.op.view.surface());
            let (stages, access) = pc.op.destination(false);
            self.barriers.image_access(
                self.cmd,
                pc.op.view.surface(),
                pc.op.view.info().levels.start,
                pc.op.view.info().layers.start,
                stages,
                access,
                true,
                false,
            );
            pc.op.encode(self.cmd, None);
            self.note_surface_write(pc.op.view.surface());
            self.retained.views.push(pc.op.view);
        }
    }

    pub(crate) fn retain_readback(&mut self, lease: crate::readback::Slice) {
        self.retained.readback_leases.push(lease);
    }

    pub fn set_samples(&mut self, samples: Option<&Samples>) {
        let same = match (self.active_samples.as_ref(), samples) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.queries.close_active(self.cmd);
            *self.active_samples = samples.cloned();
        }
    }

    pub fn set_predicate(&mut self, gate: Option<&Arc<Gate>>) {
        let same = match (self.active_predicate.as_ref(), gate) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        if let Some(g) = gate {
            // The arena recycles only whole unreferenced buffers. Recording
            // needs the pipeline and page, not a lease object per word.
            self.retained.retain_predicate_engine(&g.engine);
            self.retained.retain_buffer(&g.read().span.buffer);
            *self.active_predicate = Some(g.clone());
        } else {
            *self.active_predicate = None;
        }
    }

    /// Revoke weak cache hits atomically with taking the last owner. The
    /// direct heap can still be sampled by earlier commands, so destroy the
    /// physical image only when this batch has completed and reset.
    pub fn retire_if_unshared(&mut self, surface: Surface) -> Result<(), Surface> {
        let image = Arc::try_unwrap(surface.0).map_err(Surface)?;
        self.retiring_images.push(image);
        Ok(())
    }

    pub fn in_rp(&self) -> bool {
        self.rp.is_some()
    }

    pub(crate) fn end_rp(&mut self) {
        if let Some(rp) = self.rp.take() {
            self.queries.close_active(self.cmd);
            unsafe { self.ctx.vk.cmd_end_rendering(self.cmd) };
            self.barriers.release_rp_writes(&rp.written);
            *self.last_targets = Some(rp.targets);
        }
    }

    fn flush_pending_queries(&mut self) -> Result<(), Error> {
        if !self.queries.has_pending_reports() {
            return Ok(());
        }
        if self.rp.is_some() {
            self.stats.end_rp_query_flush += 1;
            self.end_rp();
        }
        if self
            .queries
            .flush_pending(&self.ctx, self.cmd, self.barriers)?
        {
            *self.resident_heap_bound = None;
        }
        self.stats.query_flushes += 1;
        Ok(())
    }

    fn drain_seeds(&mut self) {
        let seeds = self.ctx.take_direct_seeds();
        if seeds.is_empty() {
            return;
        }
        for s in seeds {
            if s.pending_seed().is_some() {
                if self.rp.is_some() {
                    self.stats.end_rp_seed += 1;
                    self.end_rp();
                }
                self.acquire_seed(&s);
            }
        }
    }

    fn note_retained_write(retained: &mut BatchRetained, surface: &Surface) {
        if retained
            .write_surfaces
            .last()
            .is_none_or(|prev| prev.identity() != surface.identity())
        {
            retained.write_surfaces.push(surface.clone());
        }
    }

    fn note_surface_write(&mut self, surface: &Surface) {
        if self
            .last_rate
            .as_ref()
            .is_some_and(|(r, _)| r.source().surface().identity() == surface.identity())
        {
            *self.last_rate = None;
        }
        Self::note_retained_write(self.retained, surface);
    }

    // Collect sampled inputs first. Otherwise the barrier before this
    // launch could mark its own storage writes visible to the next sampler.
    fn prepare_storage_images(
        &mut self,
        storage_images: &[crate::StorageImageBinding],
        stages: P,
        barriers: &mut SmallVec<[vk::ImageMemoryBarrier2<'static>; 16]>,
    ) {
        for img in storage_images {
            let surface = img.view.surface();
            self.acquire_seed(surface);
            self.barriers.storage_access_collect(img, stages, barriers);
            self.retained.views.push(img.view.clone());
            if img.write {
                self.note_surface_write(surface);
            }
        }
    }

    pub(crate) fn acquire_seed(&mut self, surface: &Surface) {
        let Some(acquired) = claim_seed(surface, self.preparation.0.seeds.family()) else {
            return;
        };
        if self.rp.is_some() {
            self.stats.end_rp_seed += 1;
            self.end_rp();
        }
        match acquired {
            AcquiredSeed::Initial(initial, s) => {
                initial.record(&s, self.cmd);
                self.note_surface_write(&s);
                self.retained.initials.push(initial);
                self.retained.surfaces.push(s);
            }
            AcquiredSeed::Transfer {
                wait_value,
                image_barrier,
                encoded_barrier,
                surface: s,
            } => {
                let encoded = encoded_barrier.into_iter().collect::<SmallVec<[_; 1]>>();
                let imgs = [image_barrier];
                unsafe {
                    self.ctx.vk.cmd_pipeline_barrier2(
                        self.cmd,
                        &vk::DependencyInfo::default()
                            .image_memory_barriers(&imgs)
                            .buffer_memory_barriers(&encoded),
                    );
                }
                let sem = self.preparation.0.seeds.timeline_semaphore();
                if let Some(existing) = self.pending_waits.iter_mut().find(|(s, _, _)| *s == sem) {
                    existing.1 = existing.1.max(wait_value);
                } else {
                    self.pending_waits.push((sem, wait_value, P::ALL_COMMANDS));
                }
                self.note_surface_write(&s);
                self.retained.surfaces.push(s);
            }
        }
    }

    fn bind_descriptors(
        &mut self,
        pipeline: &Pipeline,
        packet: &ShaderPacket,
    ) -> Result<(), Error> {
        let mut bda_roots = [0u8; 64];
        for (dst, &word) in bda_roots.chunks_exact_mut(8).zip(&packet.roots) {
            dst.copy_from_slice(&word.to_le_bytes());
        }
        if let Some(plan) = &pipeline.0.heap
            && !plan.vk.has_indirect_bindings()
        {
            if !packet.storage_images.is_empty() {
                return Err(Error::Invalid(
                    "unexpected storage image on pure-direct heap pipeline",
                ));
            }
            let next_id = plan.vk.resident_heap_identity();
            let same_resident_heap = next_id.is_some() && *self.resident_heap_bound == next_id;
            unsafe {
                plan.vk
                    .bind_direct(self.cmd, &bda_roots, same_resident_heap)
            };
            *self.resident_heap_bound = next_id;
            return Ok(());
        }
        let bound = pipeline.bind(&packet.storage_images)?;
        let next_id = bound.as_ref().and_then(|b| b.resident_heap_identity());
        let same_resident_heap = next_id.is_some() && *self.resident_heap_bound == next_id;
        match bound.as_deref() {
            Some(Bound::DirectHeap(plan)) => {
                unsafe {
                    plan.vk
                        .bind_direct(self.cmd, &bda_roots, same_resident_heap)
                };
                *self.resident_heap_bound = next_id;
            }
            Some(Bound::IndirectHeap(binding)) => {
                unsafe { binding.bind(self.cmd, &bda_roots, same_resident_heap) };
                *self.resident_heap_bound = next_id;
                self.retained.retain_bound(bound.unwrap());
            }
            Some(Bound::Set(set)) => {
                unsafe {
                    self.ctx.vk.cmd_bind_descriptor_sets(
                        self.cmd,
                        pipeline.0.point,
                        pipeline.0.layout,
                        0,
                        &[set.set],
                        &[],
                    );
                    self.ctx.vk.cmd_push_constants(
                        self.cmd,
                        pipeline.0.layout,
                        pipeline.0.stages,
                        0,
                        &bda_roots,
                    );
                }
                *self.resident_heap_bound = None;
                self.retained.retain_bound(bound.unwrap());
            }
            None => {
                unsafe {
                    self.ctx.vk.cmd_push_constants(
                        self.cmd,
                        pipeline.0.layout,
                        pipeline.0.stages,
                        0,
                        &bda_roots,
                    );
                }
                *self.resident_heap_bound = None;
            }
        }
        Ok(())
    }

    pub fn draw(
        &mut self,
        pipeline: &Pipeline,
        packet: &ShaderPacket,
        draw: &Draw,
        sample_policy: SamplePolicy,
    ) -> Result<(), Error> {
        self.draw_inner(pipeline, packet, draw, sample_policy, false)
    }

    pub fn draw_validated(
        &mut self,
        pipeline: &Pipeline,
        packet: &ShaderPacket,
        draw: &Draw,
        sample_policy: SamplePolicy,
    ) -> Result<(), Error> {
        self.draw_inner(pipeline, packet, draw, sample_policy, true)
    }

    fn draw_inner(
        &mut self,
        pipeline: &Pipeline,
        packet: &ShaderPacket,
        draw: &Draw,
        sample_policy: SamplePolicy,
        validated: bool,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.ctx, &pipeline.0.ctx) {
            return Err(Error::WrongDevice);
        }
        let installed = &pipeline.0;
        let handle = pipeline.wait_executable()?;
        let output = installed
            .output
            .as_ref()
            .ok_or(Error::Invalid("graphics draw requires graphics pipeline"))?;
        if !validated {
            draw.check()?;
            output.check(draw, installed)?;
            if let Some((decl, values)) = installed.raster_values.zip(draw.raster_values.as_ref()) {
                decl.check(values, &self.ctx.caps)?;
            }
        }

        // Check whether any pending batched occlusion/timestamp reports write into
        // inputs consumed by this draw. Normal draws do not overlap report buffers,
        // allowing hundreds of bounding-box queries + reports to batch in one RP.
        if self.queries.has_pending_reports() {
            let mut overlaps = false;
            if let Some(gate) = &self.active_predicate {
                overlaps |= self.queries.overlaps_span(&gate.read().span);
            }
            if !overlaps {
                match &draw.args {
                    DrawArgs::Indirect { source, .. } | DrawArgs::MeshIndirect { source } => {
                        overlaps |= self.queries.overlaps_span(&source.span);
                    }
                    _ => {}
                }
            }
            if !overlaps {
                for (_, v) in draw.vertices.iter() {
                    if self.queries.overlaps_span(&v.span) {
                        overlaps = true;
                        break;
                    }
                }
            }
            if !overlaps && let Some((idx, _)) = &draw.index {
                overlaps |= self.queries.overlaps_span(&idx.span);
            }
            if !overlaps {
                overlaps = packet
                    .retained
                    .iter()
                    .any(|s| s.guest_mapped() && self.queries.overlaps_span(&s.span));
            }
            if overlaps {
                self.flush_pending_queries()?;
            }
        }

        // Acquire any pending image seeds (e.g. texture uploads or rate image).
        self.drain_seeds();
        if self.barriers.has_transfer_writes() {
            if self.rp.is_some() {
                self.stats.end_rp_transfer_flush += 1;
                self.end_rp();
            }
            self.barriers.flush_transfer_writes(self.cmd);
        }
        for v in draw.targets() {
            self.acquire_seed(v.surface());
        }
        if let Some(rate) = &draw.rate {
            self.acquire_seed(rate.source().surface());
        }
        let storage_stages = crate::texture::shader_stages(&self.ctx.caps);
        if !packet.storage_images.is_empty()
            && self.rp.is_some()
            && self
                .barriers
                .storage_images_need_barrier(&packet.storage_images, storage_stages)
        {
            self.stats.end_rp_storage += 1;
            self.end_rp();
        }

        // Fold any pending unpredicated single-layer clears that match this
        // opening render pass into native LOAD_OP_CLEAR; flush unmatched clears
        // before barrier/sampled-write resolution so ordering stays exact.
        let mut folded_clears = AttachmentClears::default();
        let mut folded_color_mask = 0u64;
        let mut folded_depth = false;
        let mut folded_stencil = false;
        let mut folded_count = 0u32;
        if !self.pending_clears.is_empty() {
            debug_assert!(self.rp.is_none());
            let pending = std::mem::take(self.pending_clears);
            let mut matched: SmallVec<[(PendingClear, Option<usize>, bool, bool); 4]> =
                SmallVec::new();
            let mut unmatched: SmallVec<[PendingClear; 4]> = SmallVec::new();
            for pc in pending {
                let surface_handle = pc.op.view.surface().0.handle;
                let storage_conflict = packet
                    .storage_images
                    .iter()
                    .any(|si| si.view.surface().0.handle == surface_handle);
                let rate_conflict = draw
                    .rate
                    .as_ref()
                    .is_some_and(|r| r.source().surface().0.handle == surface_handle);
                let can_fold = !storage_conflict
                    && !rate_conflict
                    && pc.op.layers == 1
                    && pc.op.area == draw.area;
                if can_fold && pc.op.aspects == vk::ImageAspectFlags::COLOR {
                    if let Some(slot) = draw.colors.iter().position(|c| {
                        c.as_ref()
                            .is_some_and(|v| v.0.handle == pc.op.view.0.handle)
                    }) {
                        matched.push((pc, Some(slot), false, false));
                        continue;
                    }
                } else if can_fold && pc.op.aspects != vk::ImageAspectFlags::COLOR {
                    let has_d = pc.op.aspects.contains(vk::ImageAspectFlags::DEPTH);
                    let has_s = pc.op.aspects.contains(vk::ImageAspectFlags::STENCIL);
                    let d_ok = !has_d
                        || draw
                            .depth
                            .as_ref()
                            .is_some_and(|v| v.0.handle == pc.op.view.0.handle);
                    let s_ok = !has_s
                        || draw
                            .stencil
                            .as_ref()
                            .is_some_and(|v| v.0.handle == pc.op.view.0.handle);
                    if d_ok && s_ok && (has_d || has_s) {
                        matched.push((pc, None, has_d, has_s));
                        continue;
                    }
                }
                unmatched.push(pc);
            }
            if !unmatched.is_empty() && !matched.is_empty() {
                // Never reorder two clears on the same underlying VkImage.
                let mut kept = SmallVec::new();
                for item in matched {
                    let h = item.0.op.view.surface().0.handle;
                    if unmatched.iter().any(|u| u.op.view.surface().0.handle == h) {
                        unmatched.push(item.0);
                    } else {
                        kept.push(item);
                    }
                }
                matched = kept;
            }
            if !unmatched.is_empty() {
                self.emit_standalone_clears(unmatched);
            }
            for (pc, color_slot, has_d, has_s) in matched {
                if let Some(slot) = color_slot {
                    if slot < 8 {
                        folded_clears.colors[slot] = Some(pc.op.value);
                        folded_color_mask |= 1u64 << slot;
                        folded_count += 1;
                    } else {
                        self.emit_standalone_clears(smallvec::smallvec![pc]);
                    }
                } else {
                    if has_d {
                        folded_clears.depth = Some(unsafe { pc.op.value.depth_stencil.depth });
                        folded_depth = true;
                    }
                    if has_s {
                        folded_clears.stencil = Some(unsafe { pc.op.value.depth_stencil.stencil });
                        folded_stencil = true;
                    }
                    folded_count += 1;
                }
            }
        }
        let slot_cleared = |slot: AttachmentSlot| match slot {
            AttachmentSlot::Color(i) => i < 64 && (folded_color_mask & (1u64 << i)) != 0,
            AttachmentSlot::Depth => folded_depth,
            AttachmentSlot::Stencil => folded_stencil,
        };

        // Compute AttachmentStores for this draw from actual output write roles.
        let mut draw_stores = AttachmentStores::default();
        output.attachment_slots(draw, |slot, _, writes| {
            if !writes && !slot_cleared(slot) {
                draw_stores.retain_readonly(slot);
            }
        });

        // Gather non-RP buffer hazards (vertex, index, indirect, predicate) in one Blood batch.
        let mut buf_barriers = SmallVec::new();
        {
            let mut spans = [blood_ffi::hazards::SpanScope::default(); 20];
            let mut n = 0usize;
            for (_, v) in draw.vertices.iter() {
                if v.span.len != 0 && n < spans.len() {
                    spans[n] = blood_ffi::hazards::SpanScope::new(
                        ash::vk::Handle::as_raw(v.span.buffer.handle),
                        v.span.offset,
                        v.span.len,
                        P::VERTEX_ATTRIBUTE_INPUT.as_raw(),
                        A::VERTEX_ATTRIBUTE_READ.as_raw(),
                        false,
                    );
                    n += 1;
                }
            }
            if let Some((idx, _)) = &draw.index
                && idx.span.len != 0
                && n < spans.len()
            {
                spans[n] = blood_ffi::hazards::SpanScope::new(
                    ash::vk::Handle::as_raw(idx.span.buffer.handle),
                    idx.span.offset,
                    idx.span.len,
                    P::INDEX_INPUT.as_raw(),
                    A::INDEX_READ.as_raw(),
                    false,
                );
                n += 1;
            }
            match &draw.args {
                DrawArgs::Indirect { source, .. } | DrawArgs::MeshIndirect { source } => {
                    if source.span.len != 0 && n < spans.len() {
                        spans[n] = blood_ffi::hazards::SpanScope::new(
                            ash::vk::Handle::as_raw(source.span.buffer.handle),
                            source.span.offset,
                            source.span.len,
                            P::DRAW_INDIRECT.as_raw(),
                            A::INDIRECT_COMMAND_READ.as_raw(),
                            false,
                        );
                        n += 1;
                    }
                }
                _ => {}
            }
            if let Some(gate) = &self.active_predicate {
                let g = gate.read();
                if g.span.len != 0 && n < spans.len() {
                    spans[n] = blood_ffi::hazards::SpanScope::new(
                        ash::vk::Handle::as_raw(g.span.buffer.handle),
                        g.span.offset,
                        g.span.len,
                        g.scope.stages.as_raw(),
                        g.scope.access.as_raw(),
                        false,
                    );
                    n += 1;
                }
            }
            if n != 0 {
                self.barriers.read_only_batch(&spans[..n], &mut buf_barriers);
            }
        }

        let need_sampled = pipeline.0.sampled_stages;
        let need_sampled_flush = self.barriers.has_unreleased_sampled_for(need_sampled);
        let (order_bits, order_needs_rp_end) =
            self.barriers
                .pending_for_draw(packet.global_writes, need_sampled, &[]);
        let need_rp_break = !buf_barriers.is_empty()
            || need_sampled_flush
            || order_needs_rp_end
            || self
                .rp
                .as_ref()
                .is_some_and(|rp| !rp.targets.same_target(draw) || !rp.stores.allows(draw_stores));
        if need_rp_break {
            if let Some(rp) = &self.rp {
                if !rp.targets.same_target(draw) {
                    self.stats.end_rp_target += 1;
                } else if !rp.stores.allows(draw_stores) {
                    self.stats.end_rp_store += 1;
                } else if need_sampled_flush {
                    self.stats.end_rp_sampled_flush += 1;
                } else if !buf_barriers.is_empty() {
                    self.stats.end_rp_buf_barrier += 1;
                } else if order_needs_rp_end {
                    self.stats.end_rp_barrier += 1;
                }
                self.end_rp();
            }
            if !buf_barriers.is_empty() {
                self.barriers.emit_buffer_barriers(self.cmd, &buf_barriers);
            }
        }
        if order_bits != 0 {
            let in_rp = self.rp.is_some();
            if self
                .barriers
                .emit_order_bits(self.cmd, order_bits, in_rp, need_sampled, &[])
            {
                self.stats.nvn_barriers_emitted += 1;
            }
        }

        if sample_policy != SamplePolicy::Skip
            && self.active_samples.is_some()
            && self.queries.needs_sample_page()
        {
            if !self.ctx.caps.host_query_reset && self.rp.is_some() {
                self.stats.end_rp_query_flush += 1;
                self.end_rp();
            }
            self.queries.open_sample_page(self.ctx, self.cmd)?;
        }

        if self.rp.is_none() {
            let reopening_same_target = self
                .last_targets
                .as_ref()
                .is_some_and(|prev| prev.same_target(draw));
            let mut exclude_write_imgs: SmallVec<[vk::Image; 10]> = SmallVec::new();
            if reopening_same_target {
                output.attachment_slots(draw, |_, view, writes| {
                    if writes {
                        exclude_write_imgs.push(view.surface().0.handle);
                    }
                });
            }
            let mut img_barriers: SmallVec<[vk::ImageMemoryBarrier2<'static>; 16]> =
                SmallVec::new();
            let rp_flush_stages = if need_sampled.is_empty() {
                P::FRAGMENT_SHADER
            } else {
                need_sampled
            };
            if self
                .barriers
                .flush_sampled_writes_for_collect(
                    false,
                    rp_flush_stages,
                    &exclude_write_imgs,
                    &mut img_barriers,
                )
                .0
            {
                self.stats.sampled_flushes_emitted += 1;
            }
            if !packet.storage_images.is_empty() {
                self.prepare_storage_images(
                    &packet.storage_images,
                    crate::texture::shader_stages(&self.ctx.caps),
                    &mut img_barriers,
                );
            }
            // Prepare attachments before opening RP.
            let mut rp_written: SmallVec<[super::barriers::RpWrittenAttachment; 10]> =
                SmallVec::new();
            output.attachment_slots(draw, |slot, view, writes| {
                let writes = writes || slot_cleared(slot);
                let (stages, access) = match slot {
                    AttachmentSlot::Color(_) => (
                        P::COLOR_ATTACHMENT_OUTPUT,
                        if writes {
                            A::COLOR_ATTACHMENT_READ | A::COLOR_ATTACHMENT_WRITE
                        } else {
                            A::COLOR_ATTACHMENT_READ
                        },
                    ),
                    AttachmentSlot::Depth | AttachmentSlot::Stencil => (
                        P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS,
                        if writes {
                            A::DEPTH_STENCIL_ATTACHMENT_READ | A::DEPTH_STENCIL_ATTACHMENT_WRITE
                        } else {
                            A::DEPTH_STENCIL_ATTACHMENT_READ
                        },
                    ),
                };
                let surface = view.surface();
                let level = view.info().levels.start;
                let layer = view.info().layers.start;
                self.barriers.image_access_rp_collect(
                    surface,
                    level,
                    layer,
                    stages,
                    access,
                    writes,
                    &mut img_barriers,
                );
                if writes {
                    let item = (surface.0.handle, aspects(surface.0.format), stages, access);
                    if let Some(existing) = rp_written.iter_mut().find(|w| w.0 == item.0) {
                        existing.2 |= stages;
                        existing.3 |= access;
                    } else {
                        rp_written.push(item);
                    }
                    self.note_surface_write(surface);
                }
            });
            self.barriers.emit_image_barriers(self.cmd, &img_barriers);
            self.barriers.recompute_unreleased_sampled();
            if let Some(rate) = &draw.rate {
                let can_reuse_rate = self
                    .last_rate
                    .as_ref()
                    .is_some_and(|(prev, area)| prev.same_plan(rate) && *area == draw.area);
                if can_reuse_rate {
                    rate.order_reopen(self.cmd);
                    self.stats.rate_reopens += 1;
                } else {
                    rate.convert(self.cmd);
                    *self.resident_heap_bound = None;
                    *self.last_rate = Some((rate.clone(), draw.area));
                    self.stats.rate_converts += 1;
                }
            } else {
                *self.last_rate = None;
            }
            draw.begin_with_clears(
                &self.ctx,
                self.cmd,
                draw_stores,
                (folded_count != 0).then_some(&folded_clears),
            );
            self.stats.clears_folded += folded_count;
            *self.rp = Some(ActiveRenderPass {
                targets: RenderTargets::new(draw),
                stores: draw_stores,
                written: rp_written,
            });
            *self.last_targets = None;
            self.stats.rps_opened += 1;
            self.retained.views.extend(draw.targets().cloned());
            if let Some(rate) = &draw.rate {
                self.retained.rates.push(rate.clone());
            }
        } else if !packet.storage_images.is_empty() {
            self.barriers
                .note_storage_reads(&packet.storage_images, storage_stages);
            for img in &packet.storage_images {
                self.retained.views.push(img.view.clone());
            }
        }
        // A continuing pass has the same views and surface owners. Its store
        // policy only admits a subset of the opening draw's writes, already
        // retained and listed for release at end_rp.

        // Occlusion query (coalesced per draw inside RP).
        if sample_policy == SamplePolicy::Skip {
            self.stats.sample_skip += 1;
        } else {
            self.stats.sample_precise += 1;
        }
        self.queries
            .begin_draw(self.cmd, self.active_samples.as_ref(), sample_policy);

        // Bind pipeline + raster values + descriptors.
        let same_pipeline = self
            .state
            .graphics_pipeline
            .as_ref()
            .is_some_and(|prev| Arc::ptr_eq(prev, installed));
        if !same_pipeline {
            unsafe {
                self.ctx
                    .vk
                    .cmd_bind_pipeline(self.cmd, vk::PipelineBindPoint::GRAPHICS, handle);
            }
            self.state.graphics_pipeline = Some(installed.clone());
            if !installed.dynamic_vertex_input {
                self.state.vertex_input = None;
                self.state.vertices_dynamic_stride = false;
            }
            self.retained.retain_pipeline(pipeline);
        }
        if let (Some(decl), Some(values)) = (installed.raster_values, draw.raster_values.as_ref()) {
            let color_count = draw.colors.len();
            let prior = self
                .state
                .raster
                .as_ref()
                .filter(|(d, _, _)| *d == decl)
                .map(|(_, v, c)| (v, *c));
            if prior != Some((values, color_count)) {
                decl.encode(values, &self.ctx, self.cmd, color_count, prior);
                self.state.raster = Some((decl, *values, color_count));
            }
        } else {
            self.state.raster = None;
        }
        self.bind_descriptors(pipeline, packet)?;

        let retain_vi = draw.vertex_input.as_ref().is_some_and(|vi| {
            !self
                .state
                .vertex_input
                .as_ref()
                .is_some_and(|prev| Arc::ptr_eq(prev, vi))
        });

        // Record draw (gated if conditional rendering is active).
        let dyn_vi = installed.dynamic_vertex_input;
        if let Some(gate) = &self.active_predicate {
            let ctx = self.ctx;
            let cmd = self.cmd;
            let state = &mut *self.state;
            gate.execute(cmd, || {
                draw.encode(ctx, cmd, dyn_vi, Some(state));
            });
        } else {
            draw.encode(self.ctx, self.cmd, dyn_vi, Some(self.state));
        }

        for (_, v) in draw.vertices.iter() {
            self.retained.retain_slice_buffer(v);
        }
        if retain_vi && let Some(vi) = &draw.vertex_input {
            self.retained.retain_vertex_input(vi);
        }
        if let Some((idx, _)) = &draw.index {
            self.retained.retain_slice_buffer(idx);
        }
        match &draw.args {
            DrawArgs::Indirect { source, .. } | DrawArgs::MeshIndirect { source } => {
                self.retained.retain_slice_buffer(source);
            }
            _ => {}
        }
        for s in &packet.retained {
            self.retained.retain_slice_buffer(s);
        }
        if packet.global_writes {
            self.barriers
                .note_global_write(crate::texture::shader_stages(&self.ctx.caps));
            self.barriers.note_writes_host_imported();
            self.barriers.record_shader_write_slices(&packet.retained);
        }
        self.stats.draws += 1;
        Ok(())
    }

    fn begin_dispatch(&mut self, pipeline: &Pipeline, packet: &ShaderPacket) -> Result<(), Error> {
        if self.rp.is_some() {
            self.stats.end_rp_dispatch += 1;
            self.end_rp();
        }
        let need_sampled = pipeline.0.sampled_stages & P::COMPUTE_SHADER;
        if !self.pending_clears.is_empty()
            && (!need_sampled.is_empty()
                || packet.storage_images.iter().any(|img| {
                    let h = img.view.surface().0.handle;
                    self.pending_clears
                        .iter()
                        .any(|pc| pc.op.view.surface().0.handle == h)
                }))
        {
            self.flush_pending_clears();
        }
        *self.last_targets = None;
        self.flush_pending_queries()?;
        if self
            .barriers
            .flush_compute_pending_order(self.cmd, need_sampled)
        {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.drain_seeds();
        self.barriers.flush_transfer_writes(self.cmd);
        let mut barriers = SmallVec::new();
        if !need_sampled.is_empty()
            && self
                .barriers
                .flush_sampled_writes_for_collect(false, need_sampled, &[], &mut barriers)
                .0
        {
            self.stats.sampled_flushes_emitted += 1;
        }
        self.prepare_storage_images(&packet.storage_images, P::COMPUTE_SHADER, &mut barriers);
        self.barriers.emit_image_barriers(self.cmd, &barriers);
        Ok(())
    }

    pub fn dispatch(
        &mut self,
        pipeline: &Pipeline,
        packet: &ShaderPacket,
        groups: [u32; 3],
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.ctx, &pipeline.0.ctx) {
            return Err(Error::WrongDevice);
        }
        if pipeline.0.point != vk::PipelineBindPoint::COMPUTE {
            return Err(Error::Invalid("dispatch requires compute pipeline"));
        }
        let handle = pipeline.wait_executable()?;
        self.begin_dispatch(pipeline, packet)?;

        if let Some(gate) = &self.active_predicate {
            let mut b = SmallVec::new();
            self.barriers
                .read_only_span(&gate.read().span, gate.read().scope, &mut b);
            self.barriers.emit_buffer_barriers(self.cmd, &b);
        }
        unsafe {
            self.ctx
                .vk
                .cmd_bind_pipeline(self.cmd, vk::PipelineBindPoint::COMPUTE, handle);
        }
        self.retained.pipelines.push(pipeline.clone());
        self.bind_descriptors(pipeline, packet)?;
        if let Some(gate) = &self.active_predicate {
            let vk = &self.ctx.vk;
            let cmd = self.cmd;
            gate.execute(cmd, || unsafe {
                vk.cmd_dispatch(cmd, groups[0], groups[1], groups[2]);
            });
        } else {
            unsafe {
                self.ctx
                    .vk
                    .cmd_dispatch(self.cmd, groups[0], groups[1], groups[2]);
            }
        }
        self.retained.slices.extend(packet.retained.iter().cloned());
        if packet.global_writes {
            self.barriers.note_global_write(P::COMPUTE_SHADER);
            self.barriers.note_writes_host_imported();
            self.barriers.record_shader_write_slices(&packet.retained);
        }
        self.stats.dispatches += 1;
        Ok(())
    }

    pub fn dispatch_indirect(
        &mut self,
        pipeline: &Pipeline,
        packet: &ShaderPacket,
        indirect: &PhysicalSlice,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.ctx, &pipeline.0.ctx) {
            return Err(Error::WrongDevice);
        }
        if pipeline.0.point != vk::PipelineBindPoint::COMPUTE {
            return Err(Error::Invalid(
                "dispatch_indirect requires compute pipeline",
            ));
        }
        let handle = pipeline.wait_executable()?;
        self.begin_dispatch(pipeline, packet)?;

        self.barriers.buffer_batch(self.cmd, |add| {
            add(
                &indirect.span,
                Scope::new(P::DRAW_INDIRECT, A::INDIRECT_COMMAND_READ, false),
            );
            if let Some(gate) = &self.active_predicate {
                add(&gate.read().span, gate.read().scope);
            }
        });
        unsafe {
            self.ctx
                .vk
                .cmd_bind_pipeline(self.cmd, vk::PipelineBindPoint::COMPUTE, handle);
        }
        self.retained.pipelines.push(pipeline.clone());
        self.retained.slices.push(indirect.clone());
        self.retained.slices.extend(packet.retained.iter().cloned());
        self.bind_descriptors(pipeline, packet)?;
        if let Some(gate) = &self.active_predicate {
            let vk = &self.ctx.vk;
            let cmd = self.cmd;
            gate.execute(cmd, || unsafe {
                vk.cmd_dispatch_indirect(cmd, indirect.span.buffer.handle, indirect.span.offset);
            });
        } else {
            unsafe {
                self.ctx.vk.cmd_dispatch_indirect(
                    self.cmd,
                    indirect.span.buffer.handle,
                    indirect.span.offset,
                );
            }
        }
        if packet.global_writes {
            self.barriers.note_global_write(P::COMPUTE_SHADER);
            self.barriers.note_writes_host_imported();
            self.barriers.record_shader_write_slices(&packet.retained);
        }
        self.stats.dispatches += 1;
        Ok(())
    }

    pub fn clear_texture(
        &mut self,
        surface: &Surface,
        region: TextureRegion,
        value: vk::ClearValue,
    ) -> Result<(), Error> {
        let op = TextureClear::prepare(&self.ctx, surface, region, value)?;
        if self.rp.is_some() {
            self.stats.end_rp_clear_texture += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        *self.last_targets = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.acquire_seed(surface);
        let write_stages = P::CLEAR;
        let write_access = A::TRANSFER_WRITE;
        self.barriers.image_region_access(
            self.cmd,
            surface,
            region,
            write_stages,
            write_access,
            true,
            false,
        );
        op.encode(self.cmd);
        self.note_surface_write(surface);
        self.retained.surfaces.push(surface.clone());
        Ok(())
    }

    pub fn clear_attachment(
        &mut self,
        view: &TextureView,
        area: vk::Rect2D,
        layers: u32,
        clear_aspects: vk::ImageAspectFlags,
        value: vk::ClearValue,
    ) -> Result<(), Error> {
        let Some(op) = Clear::prepare(&self.ctx, view, area, layers, clear_aspects, value)? else {
            return Ok(());
        };
        let gate = self.active_predicate.clone();
        // Both inline and standalone clears below store the selected
        // aspects. A predicated, partial or reinterpreted clear never proves
        // that the guest's original bytes were replaced.
        let image = &view.surface().0;
        let whole = image.info.levels == 1
            && image.info.layers == 1
            && image.info.samples == 1
            && image.info.extent == [area.extent.width, area.extent.height, 1]
            && area.offset == vk::Offset2D::default()
            && view.info().format == image.format
            && clear_aspects.contains(aspects(image.format));
        if gate.is_none() && whole {
            self.retained.cleared_surfaces.push(view.surface().clone());
        }
        // Check inline vkCmdClearAttachments eligibility inside open RP.
        let inline_slot = if layers == 1
            && let Some(rp) = &self.rp
            && area.offset.x >= rp.targets.area.offset.x
            && area.offset.y >= rp.targets.area.offset.y
            && area.offset.x + area.extent.width as i32
                <= rp.targets.area.offset.x + rp.targets.area.extent.width as i32
            && area.offset.y + area.extent.height as i32
                <= rp.targets.area.offset.y + rp.targets.area.extent.height as i32
        {
            // Confirm matching view and STORE_OP_STORE for the cleared aspect(s).
            if clear_aspects == vk::ImageAspectFlags::COLOR {
                rp.targets.colors.iter().enumerate().find_map(|(i, c)| {
                    c.as_ref()
                        .filter(|v| {
                            v.0.handle == view.0.handle
                                && rp.stores.op(AttachmentSlot::Color(i))
                                    == vk::AttachmentStoreOp::STORE
                        })
                        .map(|_| Some(i as u32))
                })
            } else {
                let d_ok = !clear_aspects.contains(vk::ImageAspectFlags::DEPTH)
                    || rp.targets.depth.as_ref().is_some_and(|v| {
                        v.0.handle == view.0.handle
                            && rp.stores.op(AttachmentSlot::Depth) == vk::AttachmentStoreOp::STORE
                    });
                let s_ok = !clear_aspects.contains(vk::ImageAspectFlags::STENCIL)
                    || rp.targets.stencil.as_ref().is_some_and(|v| {
                        v.0.handle == view.0.handle
                            && rp.stores.op(AttachmentSlot::Stencil) == vk::AttachmentStoreOp::STORE
                    });
                (d_ok && s_ok).then_some(None)
            }
        } else {
            None
        };

        if let Some(color_idx) = inline_slot {
            // No buffer hazard if gate is absent or already ordered; if predicate barrier needed, break RP.
            let mut predicate_ok = true;
            if let Some(g) = &gate {
                let mut b = SmallVec::new();
                self.barriers
                    .read_only_span(&g.read().span, g.read().scope, &mut b);
                if !b.is_empty() {
                    predicate_ok = false;
                }
            }
            if predicate_ok {
                self.queries.close_active(self.cmd);
                if self.barriers.flush_fb_pending_order(self.cmd, true) {
                    self.stats.nvn_barriers_emitted += 1;
                }
                let ca = [vk::ClearAttachment::default()
                    .aspect_mask(clear_aspects)
                    .color_attachment(color_idx.unwrap_or(0))
                    .clear_value(value)];
                let rect = [vk::ClearRect::default()
                    .rect(area)
                    .base_array_layer(0)
                    .layer_count(1)];
                let vk = &self.ctx.vk;
                let cmd = self.cmd;
                if let Some(g) = &gate {
                    g.execute(cmd, || unsafe { vk.cmd_clear_attachments(cmd, &ca, &rect) });
                } else {
                    unsafe { vk.cmd_clear_attachments(cmd, &ca, &rect) };
                }
                let surface = view.surface();
                let (stages, access) = if clear_aspects == vk::ImageAspectFlags::COLOR {
                    (P::COLOR_ATTACHMENT_OUTPUT, A::COLOR_ATTACHMENT_WRITE)
                } else {
                    (
                        P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS,
                        A::DEPTH_STENCIL_ATTACHMENT_WRITE,
                    )
                };
                if let Some(rp) = self.rp.as_mut() {
                    rp.note_written((surface.0.handle, aspects(surface.0.format), stages, access));
                }
                self.note_surface_write(surface);
                self.retained.views.push(view.clone());
                return Ok(());
            }
        }

        if self.rp.is_some() {
            self.stats.end_rp_clear_attachment += 1;
            self.end_rp();
        }
        if gate.is_none() && layers == 1 {
            let surface_handle = op.view.surface().0.handle;
            let mut replaced = false;
            let mut conflict = false;
            for existing in self.pending_clears.iter_mut() {
                if existing.op.view.surface().0.handle == surface_handle {
                    if existing.op.view.0.handle == op.view.0.handle && existing.op.area == op.area
                    {
                        if existing.op.aspects == op.aspects {
                            existing.op.value = op.value;
                            replaced = true;
                            break;
                        } else if !(existing.op.aspects & op.aspects).is_empty() {
                            conflict = true;
                            break;
                        }
                    } else {
                        conflict = true;
                        break;
                    }
                }
            }
            if conflict {
                self.flush_pending_clears();
            }
            if !replaced {
                self.pending_clears.push(PendingClear { op });
            }
            return Ok(());
        }
        self.flush_pending_clears();
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.acquire_seed(view.surface());
        if let Some(g) = &gate {
            let mut b = SmallVec::new();
            self.barriers
                .read_only_span(&g.read().span, g.read().scope, &mut b);
            self.barriers.emit_buffer_barriers(self.cmd, &b);
        }
        let (stages, access) = op.destination(gate.is_some());
        self.barriers.image_access(
            self.cmd,
            view.surface(),
            view.info().levels.start,
            view.info().layers.start,
            stages,
            access,
            true,
            false,
        );
        op.encode(self.cmd, gate.as_deref());
        self.note_surface_write(view.surface());
        self.retained.views.push(view.clone());
        Ok(())
    }

    pub fn clear_color_masked(
        &mut self,
        view: &TextureView,
        area: vk::Rect2D,
        layers: u32,
        mask: u32,
        value: vk::ClearColorValue,
    ) -> Result<(), Error> {
        let Some(op) = ColorMask::prepare(&self.ctx, view, area, layers, mask, value)? else {
            return Ok(());
        };
        let gate = self.active_predicate.clone();
        if self.rp.is_some() {
            self.stats.end_rp_clear_masked += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.acquire_seed(view.surface());
        if let Some(g) = &gate {
            let mut b = SmallVec::new();
            self.barriers
                .read_only_span(&g.read().span, g.read().scope, &mut b);
            self.barriers.emit_buffer_barriers(self.cmd, &b);
        }
        self.barriers.image_access(
            self.cmd,
            view.surface(),
            view.info().levels.start,
            view.info().layers.start,
            P::COLOR_ATTACHMENT_OUTPUT,
            A::COLOR_ATTACHMENT_READ | A::COLOR_ATTACHMENT_WRITE,
            true,
            false,
        );
        op.encode(self.cmd, gate.as_deref());
        self.state.reset();
        *self.resident_heap_bound = None;
        self.note_surface_write(view.surface());
        self.retained.surfaces.push(view.surface().clone());
        self.retained.color_masks.push(op);
        Ok(())
    }

    pub fn clear_stencil_masked(
        &mut self,
        view: &TextureView,
        area: vk::Rect2D,
        layers: u32,
        value: u32,
        mask: u32,
    ) -> Result<(), Error> {
        let Some(op) = StencilMask::prepare(&self.ctx, view, area, layers, value, mask)? else {
            return Ok(());
        };
        let gate = self.active_predicate.clone();
        if self.rp.is_some() {
            self.stats.end_rp_clear_masked += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.acquire_seed(view.surface());
        if let Some(g) = &gate {
            let mut b = SmallVec::new();
            self.barriers
                .read_only_span(&g.read().span, g.read().scope, &mut b);
            self.barriers.emit_buffer_barriers(self.cmd, &b);
        }
        self.barriers.image_access(
            self.cmd,
            view.surface(),
            view.info().levels.start,
            view.info().layers.start,
            P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS,
            A::DEPTH_STENCIL_ATTACHMENT_READ | A::DEPTH_STENCIL_ATTACHMENT_WRITE,
            true,
            false,
        );
        op.encode(self.cmd, gate.as_deref());
        self.state.reset();
        *self.resident_heap_bound = None;
        self.note_surface_write(view.surface());
        self.retained.surfaces.push(view.surface().clone());
        self.retained.stencil_masks.push(op);
        Ok(())
    }

    fn prepare_physical_copy(
        src: &PhysicalSlice,
        dst: &PhysicalSlice,
        size: u64,
    ) -> Result<(PhysicalSlice, PhysicalSlice), Error> {
        let src = src.slice(0, size)?;
        let dst = dst.slice(0, size)?;
        if src.span.overlaps(&dst.span) {
            return Err(Error::Invalid("overlapping direct physical copy"));
        }
        if !dst.writable {
            return Err(Error::Invalid("write to immutable GPU data"));
        }
        Ok((src, dst))
    }

    pub fn copy_physical(
        &mut self,
        src: &PhysicalSlice,
        dst: &PhysicalSlice,
        size: u64,
    ) -> Result<(), Error> {
        if size == 0 {
            return Ok(());
        }
        let (src, dst) = Self::prepare_physical_copy(src, dst, size)?;
        if self.rp.is_some() {
            self.stats.end_rp_copy_buffer += 1;
            self.end_rp();
        }
        if self.queries.overlaps_span(&src.span) || self.queries.overlaps_span(&dst.span) {
            self.flush_pending_queries()?;
        }
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        if let Some(gate) = self.active_predicate.clone()
            && predicate::transfer::supported_copy(&src.span, &dst.span)
        {
            self.barriers.buffer_batch(self.cmd, |add| {
                add(
                    &src.span,
                    Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_READ, false),
                );
                add(
                    &dst.span,
                    Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true),
                );
                add(&gate.read().span, gate.read().scope);
            });
            gate.dispatch_copy(self.cmd, &src.span, &dst.span);
            *self.resident_heap_bound = None;
            self.retained.slices.push(src);
            self.retained.slices.push(dst);
            return Ok(());
        }
        self.copy_spans(&src.span, &dst.span)?;
        self.retained.slices.push(src);
        self.retained.slices.push(dst);
        Ok(())
    }

    /// Unconditionally patch draw operand words (bypassing `active_predicate`)
    /// so `draw()`'s `flush_transfer_writes()` always orders this write.
    pub fn patch_draw_operand(
        &mut self,
        src: &PhysicalSlice,
        dst: &PhysicalSlice,
        size: u64,
    ) -> Result<(), Error> {
        if size == 0 {
            return Ok(());
        }
        let (src, dst) = Self::prepare_physical_copy(src, dst, size)?;
        if self.rp.is_some() {
            self.stats.end_rp_patch += 1;
            self.end_rp();
        }
        if self.queries.overlaps_span(&src.span) || self.queries.overlaps_span(&dst.span) {
            self.flush_pending_queries()?;
        }
        self.copy_spans(&src.span, &dst.span)?;
        self.retained.slices.push(src);
        self.retained.slices.push(dst);
        Ok(())
    }

    pub fn clear_physical(&mut self, dst: &PhysicalSlice, word: u32) -> Result<(), Error> {
        if dst.span.offset % 4 != 0 || dst.size() % 4 != 0 {
            return Err(Error::Invalid("unaligned physical fill"));
        }
        if !dst.writable {
            return Err(Error::Invalid("write to immutable GPU data"));
        }
        if self.rp.is_some() {
            self.stats.end_rp_clear_buffer += 1;
            self.end_rp();
        }
        if self.queries.overlaps_span(&dst.span) {
            self.flush_pending_queries()?;
        }
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        if let Some(gate) = self.active_predicate.clone()
            && predicate::transfer::supported_fill(&dst.span)
        {
            self.barriers.buffer_batch(self.cmd, |add| {
                add(
                    &dst.span,
                    Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true),
                );
                add(&gate.read().span, gate.read().scope);
            });
            gate.dispatch_fill(self.cmd, &dst.span, word);
            *self.resident_heap_bound = None;
            self.retained.slices.push(dst.clone());
            return Ok(());
        }
        self.barriers.buffer_access(
            self.cmd,
            &dst.span,
            Scope::new(P::CLEAR, A::TRANSFER_WRITE, true),
        );
        self.barriers.note_transfer_write();
        unsafe {
            self.ctx.vk.cmd_fill_buffer(
                self.cmd,
                dst.span.buffer.handle,
                dst.span.offset,
                dst.span.len,
                word,
            );
        }
        self.retained.slices.push(dst.clone());
        Ok(())
    }

    pub fn upload_physical(&mut self, dst: &PhysicalSlice, bytes: &[u8]) -> Result<(), Error> {
        if bytes.is_empty() {
            return Ok(());
        }
        if !dst.writable {
            return Err(Error::Invalid("write to immutable GPU data"));
        }
        let dst = dst.slice(0, bytes.len() as u64)?;
        let staged = self.preparation.0.uploads.capture(&self.ctx, bytes)?;
        if self.rp.is_some() {
            self.stats.end_rp_upload += 1;
            self.end_rp();
        }
        if self.queries.overlaps_span(&dst.span) {
            self.flush_pending_queries()?;
        }
        self.copy_spans(&staged, &dst.span)?;
        self.retained.retain_slice_buffer(&dst);
        self.retained.retain_buffer(&staged.buffer);
        Ok(())
    }

    pub(crate) fn copy_spans(&mut self, src: &Span, dst: &Span) -> Result<(), Error> {
        if src.len == 0 {
            return Ok(());
        }
        if self.rp.is_some() {
            self.stats.end_rp_copy_buffer += 1;
            self.end_rp();
        }
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.barriers.buffer_batch(self.cmd, |add| {
            add(src, Scope::new(P::COPY, A::TRANSFER_READ, false));
            add(dst, Scope::new(P::COPY, A::TRANSFER_WRITE, true));
        });
        self.barriers.note_transfer_write();
        unsafe {
            self.ctx.vk.cmd_copy_buffer(
                self.cmd,
                src.buffer.handle,
                dst.buffer.handle,
                &[vk::BufferCopy {
                    src_offset: src.offset,
                    dst_offset: dst.offset,
                    size: src.len,
                }],
            );
        }
        self.retained.retain_buffer(&src.buffer);
        self.retained.retain_buffer(&dst.buffer);
        Ok(())
    }

    pub fn copy_buffer_to_texture(
        &mut self,
        src: &PhysicalSlice,
        dst: &Surface,
        region: TextureRegion,
        row_bytes: u64,
        image_bytes: u64,
    ) -> Result<(), Error> {
        self.buffer_texture(dst, region, src, row_bytes, image_bytes, false)
    }

    pub fn copy_texture_to_buffer(
        &mut self,
        src: &Surface,
        region: TextureRegion,
        dst: &PhysicalSlice,
        row_bytes: u64,
        image_bytes: u64,
    ) -> Result<(), Error> {
        self.buffer_texture(src, region, dst, row_bytes, image_bytes, true)
    }

    fn buffer_texture(
        &mut self,
        surface: &Surface,
        region: TextureRegion,
        buffer: &PhysicalSlice,
        row_bytes: u64,
        image_bytes: u64,
        download: bool,
    ) -> Result<(), Error> {
        if self.rp.is_some() {
            self.stats.end_rp_copy_texture += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        *self.last_targets = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.acquire_seed(surface);
        let (op, spans) = ImageCopy::prepare_buffer_copy(
            &self.ctx,
            &self.preparation.0.astc,
            surface,
            region,
            buffer,
            row_bytes,
            image_bytes,
            download,
        )?;
        if self.queries.overlaps_span(&buffer.span)
            || spans.iter().any(|sp| self.queries.overlaps_span(sp))
        {
            self.flush_pending_queries()?;
        }
        match op {
            CopyBufferOp::Regions(reg) => {
                self.record_transfer_regions(&reg);
            }
            CopyBufferOp::AstcRead(read) => {
                for sp in &spans {
                    self.barriers.buffer_access(
                        self.cmd,
                        sp,
                        Scope::new(P::COPY, A::TRANSFER_WRITE, true),
                    );
                }
                self.barriers.image_region_access(
                    self.cmd,
                    surface,
                    region,
                    P::COPY,
                    A::TRANSFER_READ,
                    false,
                    false,
                );
                read.record(self.cmd);
                self.retained.astc_reads.push(read);
            }
            CopyBufferOp::AstcDecode(decode) => {
                for sp in &spans {
                    self.barriers.buffer_access(
                        self.cmd,
                        sp,
                        Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_READ, false),
                    );
                }
                self.barriers.image_region_access(
                    self.cmd,
                    surface,
                    region,
                    P::COMPUTE_SHADER,
                    A::SHADER_STORAGE_WRITE,
                    true,
                    false,
                );
                decode.record(self.cmd);
                *self.resident_heap_bound = None;
                self.note_surface_write(surface);
                self.retained.astc_decodes.push(decode);
            }
        }
        self.retained.surfaces.push(surface.clone());
        self.retained.slices.push(buffer.clone());
        Ok(())
    }

    fn record_transfer_regions(&mut self, reg: &TransferRegions) {
        let stage = P::COPY;
        let access = if reg.read {
            A::TRANSFER_WRITE
        } else {
            A::TRANSFER_READ
        };
        if reg.ranges.is_empty() {
            self.barriers
                .buffer_access(self.cmd, &reg.buffer, Scope::new(stage, access, reg.read));
        } else {
            self.barriers.buffer_batch(self.cmd, |add| {
                for r in &reg.ranges {
                    add(
                        &reg.buffer.slice(r.start, r.end - r.start),
                        Scope::new(stage, access, reg.read),
                    );
                }
            });
        }
        if let Some(first) = reg.regions.first() {
            let level = first.image_subresource.mip_level;
            let layer = first.image_subresource.base_array_layer;
            self.barriers.image_access(
                self.cmd,
                &reg.image,
                level,
                layer,
                P::COPY,
                if reg.read {
                    A::TRANSFER_READ
                } else {
                    A::TRANSFER_WRITE
                },
                !reg.read,
                false,
            );
        }
        reg.record(self.cmd);
        if !reg.read {
            self.note_surface_write(&reg.image);
        }
        self.retained.surfaces.push(reg.image.clone());
        self.retained.buffers.push(reg.buffer.buffer.clone());
    }

    pub fn copy_texture(
        &mut self,
        src: &Surface,
        from: TextureRegion,
        dst: &Surface,
        to: TextureRegion,
    ) -> Result<(), Error> {
        if self.rp.is_some() {
            self.stats.end_rp_copy_texture += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        *self.last_targets = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.acquire_seed(src);
        self.acquire_seed(dst);
        let copy =
            ImageCopy::prepare_image_copy(&self.ctx, &self.preparation.0.astc, src, from, dst, to)?;
        self.record_image_copy(&copy);
        Ok(())
    }

    pub fn copy_image_replica(&mut self, replica: &ImageReplica) -> Result<(), Error> {
        if self.rp.is_some() {
            self.stats.end_rp_alias += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        *self.last_targets = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.stats.alias_copies += 1;
        self.acquire_seed(&replica.copy().src);
        self.acquire_seed(&replica.copy().dst);
        self.record_image_copy(replica.copy());
        Ok(())
    }

    /// Batch multiple subresource replica transfers sharing one `(src, dst)`
    /// pair into a single barrier pass and `vkCmdCopyImage`.
    pub fn copy_image_replicas(&mut self, replicas: &[ImageReplica]) -> Result<(), Error> {
        if replicas.is_empty() {
            return Ok(());
        }
        if replicas.len() == 1 {
            return self.copy_image_replica(&replicas[0]);
        }
        let first = replicas[0].copy();
        let batchable = replicas.iter().all(|r| {
            let c = r.copy();
            Arc::ptr_eq(&c.src.0, &first.src.0)
                && Arc::ptr_eq(&c.dst.0, &first.dst.0)
                && c.replica_region().is_some()
                && !(Arc::ptr_eq(&c.src.0, &c.dst.0)
                    && c.from.level == c.to.level
                    && c.from.layer == c.to.layer)
        });
        if !batchable {
            for replica in replicas {
                self.copy_image_replica(replica)?;
            }
            return Ok(());
        }
        if self.rp.is_some() {
            self.stats.end_rp_alias += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        *self.last_targets = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.stats.alias_copies += 1;
        self.acquire_seed(&first.src);
        self.acquire_seed(&first.dst);
        let mut regions: SmallVec<[vk::ImageCopy; 8]> = SmallVec::with_capacity(replicas.len());
        for replica in replicas {
            let c = replica.copy();
            self.barriers.image_region_access(
                self.cmd,
                &c.src,
                c.from,
                P::COPY | P::BLIT,
                A::TRANSFER_READ,
                false,
                false,
            );
            self.barriers.image_region_access(
                self.cmd,
                &c.dst,
                c.to,
                P::COPY | P::BLIT,
                A::TRANSFER_WRITE,
                true,
                false,
            );
            if let Some(region) = c.replica_region() {
                regions.push(region);
            }
        }
        unsafe {
            self.ctx.vk.cmd_copy_image(
                self.cmd,
                first.src.0.handle,
                vk::ImageLayout::GENERAL,
                first.dst.0.handle,
                vk::ImageLayout::GENERAL,
                &regions,
            );
        }
        self.note_surface_write(&first.dst);
        self.retained.surfaces.push(first.src.clone());
        self.retained.surfaces.push(first.dst.clone());
        Ok(())
    }

    fn record_image_copy(&mut self, copy: &ImageCopy) {
        self.barriers.image_region_access(
            self.cmd,
            &copy.src,
            copy.from,
            P::COPY | P::BLIT,
            A::TRANSFER_READ,
            false,
            false,
        );
        self.barriers.image_region_access(
            self.cmd,
            &copy.dst,
            copy.to,
            P::COPY | P::BLIT,
            A::TRANSFER_WRITE,
            true,
            false,
        );
        copy.record(self.cmd);
        self.note_surface_write(&copy.dst);
        self.retained.surfaces.push(copy.src.clone());
        self.retained.surfaces.push(copy.dst.clone());
    }

    pub fn upload_texture_regions(
        &mut self,
        image: &Surface,
        uploads: &[TextureRegionUpload<'_>],
    ) -> Result<(), Error> {
        if self.rp.is_some() {
            self.stats.end_rp_upload_texture += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        *self.last_targets = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.acquire_seed(image);
        if image.0.astc.is_some() {
            if let Some(decode) = crate::astc::Decode::prepare_regions(
                &self.ctx,
                &self.preparation.0.astc,
                &self.preparation.0.uploads,
                image,
                uploads,
            )? {
                for r in decode.regions() {
                    self.barriers.image_region_access(
                        self.cmd,
                        image,
                        r,
                        P::COMPUTE_SHADER,
                        A::SHADER_STORAGE_WRITE,
                        true,
                        false,
                    );
                }
                decode.record(self.cmd);
                *self.resident_heap_bound = None;
                self.note_surface_write(image);
                self.retained.surfaces.push(image.clone());
                self.retained.astc_decodes.push(decode);
            }
            return Ok(());
        }
        let regions = TransferRegions::prepare_uploads(
            &self.ctx,
            &self.preparation.0.uploads,
            image,
            uploads,
        )?;
        for reg in &regions {
            self.record_transfer_regions(reg);
        }
        Ok(())
    }

    pub fn insert_alias(&mut self, t: &crate::AliasTransfer<'_>) -> Result<(), Error> {
        if self.rp.is_some() {
            self.stats.end_rp_alias += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        *self.last_targets = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.acquire_seed(t.image);
        let Some((op, raw_spans)) = Transfer::prepare(
            &self.ctx,
            &self.preparation.0.uploads,
            &self.preparation.0.tiling,
            &self.preparation.0.astc,
            t,
        )?
        else {
            return Ok(());
        };
        if self.queries.overlaps_span(&t.raw.span)
            || raw_spans.iter().any(|sp| self.queries.overlaps_span(sp))
        {
            self.flush_pending_queries()?;
        }
        match op {
            AliasOp::Replica(copy) => {
                self.stats.alias_copies += 1;
                self.acquire_seed(&copy.src);
                self.acquire_seed(&copy.dst);
                self.record_image_copy(&copy);
            }
            AliasOp::Linear(reg) => {
                self.stats.alias_tiled += 1;
                self.record_transfer_regions(&reg);
            }
            AliasOp::Tiled(transfer) => {
                self.stats.alias_tiled += 1;
                let to_raw = !transfer.to_image();
                let raw_scope = Scope::new(
                    P::COMPUTE_SHADER,
                    if to_raw {
                        A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE
                    } else {
                        A::SHADER_STORAGE_READ
                    },
                    to_raw,
                );
                self.barriers.buffer_batch(self.cmd, |add| {
                    for sp in &raw_spans {
                        add(sp, raw_scope);
                    }
                });
                if to_raw {
                    for sp in transfer.raw_spans() {
                        self.barriers.record_write_span(&sp);
                    }
                }
                for (r, overwrite) in transfer.regions() {
                    let _ = overwrite;
                    self.barriers.image_region_access(
                        self.cmd,
                        transfer.image(),
                        r,
                        P::COPY | P::COMPUTE_SHADER,
                        if to_raw {
                            A::TRANSFER_READ
                        } else {
                            A::TRANSFER_WRITE
                        },
                        !to_raw,
                        false,
                    );
                }
                transfer.record(self.cmd);
                *self.resident_heap_bound = None;
                if to_raw {
                    self.barriers.note_global_write(P::COMPUTE_SHADER);
                } else {
                    self.note_surface_write(transfer.image());
                }
                self.retained.surfaces.push(transfer.image().clone());
                self.retained.tiling_transfers.push(transfer);
                self.retained.slices.push(t.raw.clone());
            }
        }
        Ok(())
    }

    pub fn event_signal(
        &mut self,
        dst: &PhysicalSlice,
        add: bool,
        value: u32,
    ) -> Result<(), Error> {
        if dst.size() != 4 || !dst.address().is_multiple_of(4) {
            return Err(Error::Invalid("unaligned event signal"));
        }
        if !Arc::ptr_eq(&dst.span.buffer.ctx, &self.ctx) {
            return Err(Error::WrongDevice);
        }
        let Some(engine) = self.events else {
            return Err(Error::Invalid("event engine not initialized"));
        };
        if self.rp.is_some() {
            self.stats.end_rp_event += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        self.flush_pending_queries()?;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.barriers.flush_for_event_signal(self.cmd);
        self.barriers.buffer_access(
            self.cmd,
            &dst.span,
            Scope::new(
                P::COMPUTE_SHADER,
                A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                true,
            ),
        );
        engine.record_signal(self.cmd, &dst.span, add, value);
        *self.resident_heap_bound = None;
        self.retained.slices.push(dst.clone());
        Ok(())
    }

    pub fn barrier(&mut self, barrier: Barrier) -> Result<(), Error> {
        let flushes_images = barrier.global_scope()
            || (barrier.guest_bits().unwrap_or(0) & (0x10 | 0x20)) != 0
            || matches!(barrier.tiled_action(), Some(2..=4));
        if flushes_images {
            self.flush_pending_clears();
        }
        if self.queries.has_pending_reports() && barrier.global_scope() {
            self.flush_pending_queries()?;
        }
        if self.barriers.queue_nvn_barrier(barrier) {
            if self.rp.is_some() {
                self.stats.end_rp_barrier += 1;
                self.end_rp();
                *self.last_targets = None;
            }
            if self.barriers.nvn_barrier(self.cmd, barrier, false) {
                self.stats.nvn_barriers_emitted += 1;
            }
        }
        Ok(())
    }

    fn prepare_report(&mut self, copies: usize, timed: bool) -> Result<(), Error> {
        if self.queries.should_flush_before_append(copies) {
            self.flush_pending_queries()?;
        }
        // Even the very first timestamp can need a device reset. Flushing
        // an empty report table would not close an active render pass.
        if timed
            && !self.ctx.caps.host_query_reset
            && self.queries.needs_tick_page()
            && self.rp.is_some()
        {
            self.stats.end_rp_query_flush += 1;
            self.end_rp();
        }
        Ok(())
    }

    pub fn sample_reset(&mut self, samples: &Samples) -> Result<(), Error> {
        if !samples.valid_on(&self.ctx) {
            return Err(Error::WrongDevice);
        }
        self.prepare_report(0, false)?;
        self.queries.queue_sample_reset(self.cmd, samples);
        Ok(())
    }

    pub fn sample_report(&mut self, samples: &Samples, dst: &PhysicalSlice) -> Result<(), Error> {
        if !samples.valid_on(&self.ctx) {
            return Err(Error::WrongDevice);
        }
        if dst.size() != 16 {
            return Err(Error::Invalid("expected a 16-byte NVN report destination"));
        }
        if dst.address() % 16 != 0 {
            return Err(Error::Invalid("unaligned NVN timestamp record"));
        }
        if samples.words().overlaps(&dst.span) {
            return Err(Error::Invalid("overlapping sample report destination"));
        }
        let extra =
            self.queries.pending_sample_count(samples) + usize::from(self.ctx.timestamps.is_some());
        self.prepare_report(extra, self.ctx.timestamps.is_some())?;
        self.queries
            .queue_sample_report(self.ctx, self.cmd, samples, &dst.span)?;
        self.retained.retain_slice_buffer(dst);
        Ok(())
    }

    pub fn report_timestamp(&mut self, dst: &PhysicalSlice, top: bool) -> Result<(), Error> {
        let Some(engine) = self.timestamp_engine else {
            return Err(Error::Invalid("NVN timestamp clock not installed"));
        };
        if dst.size() != 16 {
            return Err(Error::Invalid("expected a 16-byte NVN report destination"));
        }
        if dst.address() % 16 != 0 {
            return Err(Error::Invalid("unaligned NVN timestamp record"));
        }
        self.prepare_report(1, true)?;
        self.queries
            .queue_timestamp_report(self.ctx, self.cmd, engine, &dst.span, top)?;
        self.retained.retain_slice_buffer(dst);
        Ok(())
    }

    pub fn capture_scene(&mut self, frame: &crate::scene::SceneFrame) -> Result<(), Error> {
        let op = SceneOp::prepare_capture(&self.ctx, frame)?;
        if self.rp.is_some() {
            self.stats.end_rp_scene += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        *self.last_targets = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.drain_seeds();
        let mut scene_surfaces: SmallVec<[(Surface, TextureRegion, bool); 4]> = SmallVec::new();
        op.images(|s, r, write| scene_surfaces.push((s.clone(), r, write)));
        for (s, _, _) in &scene_surfaces {
            self.acquire_seed(s);
        }
        for (s, r, write) in scene_surfaces {
            self.barriers.image_region_access(
                self.cmd,
                &s,
                r,
                P::COPY,
                if write {
                    A::TRANSFER_WRITE
                } else {
                    A::TRANSFER_READ
                },
                write,
                false,
            );
            if write {
                self.note_surface_write(&s);
            }
            self.retained.surfaces.push(s);
        }
        op.claim()?;
        op.record(self.cmd)?;
        op.spans(|sp| self.retained.buffers.push(sp.buffer.clone()));
        self.retained.scene_ops.push(op);
        self.state.reset();
        *self.resident_heap_bound = None;
        *self.has_scene = true;
        Ok(())
    }

    pub fn reconstruct_scene(&mut self, frame: &crate::scene::SceneFrame) -> Result<(), Error> {
        let op = SceneOp::prepare_resolve(&self.ctx, frame)?;
        if self.rp.is_some() {
            self.stats.end_rp_scene += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        *self.last_targets = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.drain_seeds();
        let mut scene_surfaces: SmallVec<[(Surface, TextureRegion, bool); 4]> = SmallVec::new();
        op.images(|s, r, write| scene_surfaces.push((s.clone(), r, write)));
        for (s, _, _) in &scene_surfaces {
            self.acquire_seed(s);
        }
        for (s, r, write) in scene_surfaces {
            self.barriers.image_region_access(
                self.cmd,
                &s,
                r,
                P::COMPUTE_SHADER,
                if write {
                    A::SHADER_STORAGE_WRITE
                } else {
                    A::SHADER_SAMPLED_READ
                },
                write,
                false,
            );
            if write {
                self.note_surface_write(&s);
            }
            self.retained.surfaces.push(s);
        }
        op.claim()?;
        op.record(self.cmd)?;
        self.retained.scene_ops.push(op);
        self.state.reset();
        *self.resident_heap_bound = None;
        *self.has_scene = true;
        Ok(())
    }

    pub(crate) fn record_astc_read(
        &mut self,
        surface: &Surface,
        read: &crate::astc::Read,
    ) -> Result<(), Error> {
        if self.rp.is_some() {
            self.stats.end_rp_readback += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        *self.last_targets = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.acquire_seed(surface);
        self.barriers.buffer_access(
            self.cmd,
            &read.target,
            Scope::new(P::COPY, A::TRANSFER_WRITE, true),
        );
        self.barriers.image_region_access(
            self.cmd,
            surface,
            read.region,
            P::COPY,
            A::TRANSFER_READ,
            false,
            false,
        );
        read.record(self.cmd);
        self.retained.surfaces.push(surface.clone());
        self.retained.buffers.push(read.target.buffer.clone());
        Ok(())
    }

    pub(crate) fn copy_image_to_buffer_raw(
        &mut self,
        surface: &Surface,
        dst: &Span,
        copy: vk::BufferImageCopy,
    ) -> Result<(), Error> {
        if self.rp.is_some() {
            self.stats.end_rp_readback += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        *self.last_targets = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.acquire_seed(surface);
        let region = TextureRegion {
            level: copy.image_subresource.mip_level,
            layer: copy.image_subresource.base_array_layer,
            offset: [
                copy.image_offset.x as u32,
                copy.image_offset.y as u32,
                copy.image_offset.z as u32,
            ],
            extent: [
                copy.image_extent.width,
                copy.image_extent.height,
                copy.image_extent.depth,
            ],
            aspects: aspects(surface.0.format),
        };
        let reg = TransferRegions {
            image: surface.clone(),
            buffer: dst.clone(),
            ranges: Vec::new(),
            read: true,
            regions: vec![copy],
        };
        let _ = region;
        self.record_transfer_regions(&reg);
        Ok(())
    }

    pub(crate) fn init_surface_from_guest(&mut self, surface: &Surface, src: &Span) {
        if self.rp.is_some() {
            self.stats.end_rp_upload_texture += 1;
            self.end_rp();
        }
        self.flush_pending_clears();
        *self.last_targets = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        let copy = crate::surface::ImageCopy {
            surface: surface.clone(),
            buffer: src.clone(),
            transfer: crate::surface::Transfer::Initialise,
        };
        copy.record(self.cmd, None);
        self.note_surface_write(surface);
        self.retained.surfaces.push(surface.clone());
        self.retained.buffers.push(src.buffer.clone());
    }

    pub(crate) fn host_read_barrier(&mut self, span: &Span) -> Result<(), Error> {
        if self.rp.is_some() {
            self.stats.end_rp_readback += 1;
            self.end_rp();
        }
        self.flush_pending_queries()?;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        crate::readback::host_visibility(&self.ctx, self.cmd, span);
        Ok(())
    }

    pub fn compare_predicates_batch(
        &mut self,
        comparisons: &[predicate::Comparison],
    ) -> Result<(), Error> {
        let Some(first) = comparisons.first() else {
            return Ok(());
        };
        if comparisons
            .iter()
            .any(|c| !Arc::ptr_eq(&self.ctx, c.context()))
        {
            return Err(Error::WrongDevice);
        }
        let needs_query_flush = self.queries.has_pending_reports()
            && comparisons
                .iter()
                .any(|c| c.reads().any(|r| self.queries.overlaps_span(r)));
        if needs_query_flush {
            self.flush_pending_queries()?;
        }
        if self.rp.is_some() {
            self.stats.end_rp_compare += 1;
            self.end_rp();
        }
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        // Coalesce contiguous predicate result slabs and guest source read intervals
        // before recording into `Hazards`.
        let mut result_spans: SmallVec<[Span; 4]> = SmallVec::new();
        let mut read_spans: SmallVec<[Span; 16]> = SmallVec::new();
        let mut unique_read_bufs: SmallVec<[&Arc<Buffer>; 4]> = SmallVec::new();
        {
            let mut raw_reads: Vec<(u16, u64, u64)> = Vec::with_capacity(comparisons.len() * 2);
            for c in comparisons {
                let res = c.result();
                if let Some(last) = result_spans.last_mut()
                    && Arc::ptr_eq(&last.buffer, &res.buffer)
                    && res.offset <= last.offset + last.len
                    && res.offset + res.len >= last.offset
                {
                    let start = last.offset.min(res.offset);
                    let end = (last.offset + last.len).max(res.offset + res.len);
                    last.offset = start;
                    last.len = end - start;
                } else {
                    result_spans.push(res.clone());
                }
                for r in c.reads() {
                    let buf_idx = match unique_read_bufs
                        .iter()
                        .position(|b| Arc::ptr_eq(b, &r.buffer))
                    {
                        Some(idx) => idx as u16,
                        None => {
                            let idx = unique_read_bufs.len();
                            unique_read_bufs.push(&r.buffer);
                            idx as u16
                        }
                    };
                    raw_reads.push((buf_idx, r.offset, r.offset + r.len));
                }
            }
            raw_reads.sort_unstable();
            for (buf_idx, lo, hi) in raw_reads {
                let buf = unique_read_bufs[usize::from(buf_idx)];
                if let Some(last) = read_spans.last_mut()
                    && Arc::ptr_eq(&last.buffer, buf)
                    && lo <= (last.offset + last.len).saturating_add(64)
                {
                    let end = (last.offset + last.len).max(hi);
                    last.len = end - last.offset;
                } else {
                    read_spans.push(Span {
                        buffer: buf.clone(),
                        offset: lo,
                        len: hi - lo,
                    });
                }
            }
            let res_scope = comparisons[0].result_scope();
            let rd_scope = comparisons[0].read_scope();
            self.barriers.buffer_batch(self.cmd, |add| {
                for s in &result_spans {
                    add(s, res_scope);
                }
                for s in &read_spans {
                    add(s, rd_scope);
                }
            });
        }
        if comparisons.len() > 1 {
            let engine = comparisons[0].engine().clone();
            let table = engine.batch_data(comparisons.iter().map(|c| c.table_words(0)))?;
            engine.record_batch(
                self.cmd,
                table.buffer.address + table.offset,
                comparisons.len() as u32,
            );
            self.retained.retain_buffer(&table.buffer);
        } else {
            first.record(self.cmd);
        }
        let mut pub_barriers = SmallVec::new();
        let pub_scope = first.gate().read().scope;
        for s in &result_spans {
            self.barriers
                .read_only_span(s, pub_scope, &mut pub_barriers);
        }
        self.barriers.emit_buffer_barriers(self.cmd, &pub_barriers);
        *self.resident_heap_bound = None;
        for buf in unique_read_bufs {
            self.retained.retain_buffer(buf);
        }
        for s in &result_spans {
            self.retained.retain_buffer(&s.buffer);
        }
        self.retained.retain_predicate_engine(first.engine());
        self.stats.compare_batches += 1;
        self.stats.compare_items += comparisons.len() as u32;
        Ok(())
    }
}
