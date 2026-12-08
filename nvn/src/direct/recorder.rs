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
    draw::DynamicStateCache,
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
use ash::vk::{self, AccessFlags2 as A, Handle, PipelineStageFlags2 as P};
use platform::fast_hash::FastHashSet;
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
    pub(crate) queries: Vec<crate::samples::query::Query>,
    pub(crate) timestamp_batches: Vec<timestamp::Batch>,
    gates: Vec<Arc<Gate>>,
    gate_ptrs: FastHashSet<usize>,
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
            queries: Vec::new(),
            timestamp_batches: Vec::new(),
            gates: Vec::new(),
            gate_ptrs: FastHashSet::default(),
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
        self.queries.clear();
        self.timestamp_batches.clear();
        self.gates.clear();
        self.gate_ptrs.clear();
        self.raster_values.clear();
        self.vertex_inputs.clear();
        self.vi_ptrs.clear();
        self.readback_leases.clear();
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pipelines.is_empty()
            && self.bounds.is_empty()
            && self.surfaces.is_empty()
            && self.write_surfaces.is_empty()
            && self.scene_ops.is_empty()
            && self.views.is_empty()
            && self.rates.is_empty()
            && self.astc_decodes.is_empty()
            && self.astc_reads.is_empty()
            && self.tiling_transfers.is_empty()
            && self.color_masks.is_empty()
            && self.stencil_masks.is_empty()
            && self.slices.is_empty()
            && self.buffers.is_empty()
            && self.initials.is_empty()
            && self.queries.is_empty()
            && self.timestamp_batches.is_empty()
            && self.gates.is_empty()
            && self.raster_values.is_empty()
            && self.vertex_inputs.is_empty()
            && self.readback_leases.is_empty()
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
    pub(crate) fn retain_gate(&mut self, g: &Arc<Gate>) {
        if self.gate_ptrs.insert(Arc::as_ptr(g) as usize) {
            self.gates.push(g.clone());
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
    pub end_rp_other: u32,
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
}

pub(crate) struct ActiveRenderPass {
    pub(crate) draw: Draw,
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
    pub(crate) pending_waits: &'a mut Vec<(vk::Semaphore, u64, P)>,
    pub(crate) has_scene: &'a mut bool,
    pub(crate) rp: &'a mut Option<ActiveRenderPass>,
    pub(crate) last_rp_draw: &'a mut Option<Draw>,
    pub(crate) last_rate: &'a mut Option<(crate::RateBinding, vk::Rect2D)>,
    pub(crate) active_samples: &'a mut Option<Samples>,
    pub(crate) active_predicate: &'a mut Option<Arc<Gate>>,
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
        pending_waits: &'a mut Vec<(vk::Semaphore, u64, P)>,
        has_scene: &'a mut bool,
        rp: &'a mut Option<ActiveRenderPass>,
        last_rp_draw: &'a mut Option<Draw>,
        last_rate: &'a mut Option<(crate::RateBinding, vk::Rect2D)>,
        active_samples: &'a mut Option<Samples>,
        active_predicate: &'a mut Option<Arc<Gate>>,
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
            pending_waits,
            has_scene,
            rp,
            last_rp_draw,
            last_rate,
            active_samples,
            active_predicate,
            stats,
            events,
            timestamp_engine,
        }
    }

    pub fn context(&self) -> &Arc<Context> {
        &self.ctx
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
            self.retained.retain_gate(g);
            *self.active_predicate = Some(g.clone());
        } else {
            *self.active_predicate = None;
        }
    }

    pub fn in_rp(&self) -> bool {
        self.rp.is_some()
    }

    pub(crate) fn end_rp(&mut self) {
        if let Some(rp) = self.rp.take() {
            self.queries.close_active(self.cmd);
            unsafe { self.ctx.vk.cmd_end_rendering(self.cmd) };
            self.barriers.release_rp_writes(&rp.written);
            *self.last_rp_draw = Some(rp.draw);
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
                    self.stats.end_rp_other += 1;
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

    fn prepare_storage_images(&mut self, storage_images: &[crate::StorageImageBinding], stages: P) {
        for img in storage_images {
            let surface = img.view.surface();
            self.acquire_seed(surface);
            self.barriers.image_access(
                self.cmd,
                surface,
                img.view.info().levels.start,
                img.view.info().layers.start,
                stages,
                if img.write {
                    A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE
                } else {
                    A::SHADER_STORAGE_READ
                },
                img.write,
                false,
            );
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
            self.stats.end_rp_other += 1;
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
        let handle = pipeline
            .executable()?
            .ok_or(Error::Invalid("graphics pipeline executable not ready"))?;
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
        if !packet.storage_images.is_empty() {
            if self.rp.is_some() {
                self.stats.end_rp_other += 1;
                self.end_rp();
            }
            self.prepare_storage_images(
                &packet.storage_images,
                crate::texture::shader_stages(&self.ctx.caps),
            );
        }

        // Compute AttachmentStores for this draw from actual output write roles.
        let mut draw_stores = AttachmentStores::default();
        output.attachment_slots(draw, |slot, _, writes| {
            if !writes {
                draw_stores.retain_readonly(slot);
            }
        });

        // Gather non-RP buffer hazards (vertex, index, indirect, predicate).
        let mut buf_barriers = SmallVec::new();
        for (_, v) in draw.vertices.iter() {
            self.barriers.read_only_span(
                &v.span,
                Scope::new(P::VERTEX_ATTRIBUTE_INPUT, A::VERTEX_ATTRIBUTE_READ, false),
                &mut buf_barriers,
            );
        }
        if let Some((idx, _)) = &draw.index {
            self.barriers.read_only_span(
                &idx.span,
                Scope::new(P::INDEX_INPUT, A::INDEX_READ, false),
                &mut buf_barriers,
            );
        }
        match &draw.args {
            DrawArgs::Indirect { source, .. } | DrawArgs::MeshIndirect { source } => {
                self.barriers.read_only_span(
                    &source.span,
                    Scope::new(P::DRAW_INDIRECT, A::INDIRECT_COMMAND_READ, false),
                    &mut buf_barriers,
                );
            }
            _ => {}
        }
        if let Some(gate) = &self.active_predicate {
            self.barriers
                .read_only_span(&gate.read().span, gate.read().scope, &mut buf_barriers);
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
                .is_some_and(|rp| !rp.draw.same_target(draw) || !rp.stores.allows(draw_stores));
        if need_rp_break {
            if let Some(rp) = &self.rp {
                if !rp.draw.same_target(draw) {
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

        if self.rp.is_none() {
            let reopening_same_target = self
                .last_rp_draw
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
            // Prepare attachments before opening RP.
            let mut rp_written: SmallVec<[super::barriers::RpWrittenAttachment; 10]> =
                SmallVec::new();
            output.attachment_slots(draw, |slot, view, writes| {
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
            draw.begin(&self.ctx, self.cmd, draw_stores);
            *self.rp = Some(ActiveRenderPass {
                draw: draw.clone(),
                stores: draw_stores,
                written: rp_written,
            });
            *self.last_rp_draw = None;
            self.stats.rps_opened += 1;
            self.retained.views.extend(draw.targets().cloned());
            if let Some(rate) = &draw.rate {
                self.retained.rates.push(rate.clone());
            }
        } else if let Some(rp) = self.rp.as_mut() {
            // Track attachment writes in ongoing RP (ordered in rasterization order).
            let retained = &mut *self.retained;
            output.attachment_slots(draw, |slot, view, writes| {
                if writes {
                    let (stages, access) = match slot {
                        AttachmentSlot::Color(_) => {
                            (P::COLOR_ATTACHMENT_OUTPUT, A::COLOR_ATTACHMENT_WRITE)
                        }
                        AttachmentSlot::Depth | AttachmentSlot::Stencil => (
                            P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS,
                            A::DEPTH_STENCIL_ATTACHMENT_WRITE,
                        ),
                    };
                    let surface = view.surface();
                    rp.note_written((surface.0.handle, aspects(surface.0.format), stages, access));
                    Self::note_retained_write(retained, surface);
                }
            });
        }

        // Occlusion query (coalesced per draw inside RP).
        if sample_policy == SamplePolicy::Skip {
            self.stats.sample_skip += 1;
        } else {
            self.stats.sample_precise += 1;
        }
        self.queries
            .begin_draw(self.cmd, self.active_samples.as_ref(), sample_policy)?;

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
            let color_count = output.roles_for(draw).color_count();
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
        let handle = pipeline
            .executable()?
            .ok_or(Error::Invalid("compute pipeline executable not ready"))?;
        if self.rp.is_some() {
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
        *self.last_rp_draw = None;
        self.flush_pending_queries()?;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.drain_seeds();
        self.prepare_storage_images(&packet.storage_images, P::COMPUTE_SHADER);
        self.barriers.flush_transfer_writes(self.cmd);
        if self
            .barriers
            .flush_sampled_writes_for(self.cmd, false, P::COMPUTE_SHADER, &[])
        {
            self.stats.sampled_flushes_emitted += 1;
        }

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
        let handle = pipeline
            .executable()?
            .ok_or(Error::Invalid("compute pipeline executable not ready"))?;
        if self.rp.is_some() {
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
        *self.last_rp_draw = None;
        self.flush_pending_queries()?;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.drain_seeds();
        self.prepare_storage_images(&packet.storage_images, P::COMPUTE_SHADER);
        self.barriers.flush_transfer_writes(self.cmd);
        if self
            .barriers
            .flush_sampled_writes_for(self.cmd, false, P::COMPUTE_SHADER, &[])
        {
            self.stats.sampled_flushes_emitted += 1;
        }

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
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
        *self.last_rp_draw = None;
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
        // Check inline vkCmdClearAttachments eligibility inside open RP.
        let inline_slot = if layers == 1
            && let Some(rp) = &self.rp
            && area.offset.x >= rp.draw.area.offset.x
            && area.offset.y >= rp.draw.area.offset.y
            && area.offset.x + area.extent.width as i32
                <= rp.draw.area.offset.x + rp.draw.area.extent.width as i32
            && area.offset.y + area.extent.height as i32
                <= rp.draw.area.offset.y + rp.draw.area.extent.height as i32
        {
            // Confirm matching view and STORE_OP_STORE for the cleared aspect(s).
            if clear_aspects == vk::ImageAspectFlags::COLOR {
                rp.draw.colors.iter().enumerate().find_map(|(i, c)| {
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
                    || rp.draw.depth.as_ref().is_some_and(|v| {
                        v.0.handle == view.0.handle
                            && rp.stores.op(AttachmentSlot::Depth) == vk::AttachmentStoreOp::STORE
                    });
                let s_ok = !clear_aspects.contains(vk::ImageAspectFlags::STENCIL)
                    || rp.draw.stencil.as_ref().is_some_and(|v| {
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
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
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
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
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
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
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
            self.stats.end_rp_other += 1;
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
            self.barriers.record_write_span(&dst.span);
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
            self.stats.end_rp_other += 1;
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
            self.barriers.record_write_span(&dst.span);
            gate.dispatch_fill(self.cmd, &dst.span, word);
            *self.resident_heap_bound = None;
            self.retained.slices.push(dst.clone());
            return Ok(());
        }
        self.barriers.buffer_access(
            self.cmd,
            &dst.span,
            Scope::new(P::CLEAR, A::TRANSFER_WRITE, true),
            true,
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
            self.stats.end_rp_other += 1;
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
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
        *self.last_rp_draw = None;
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
                        true,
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
                        false,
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
            self.barriers.buffer_access(
                self.cmd,
                &reg.buffer,
                Scope::new(stage, access, reg.read),
                reg.read,
            );
        } else {
            self.barriers.buffer_batch(self.cmd, |add| {
                for r in &reg.ranges {
                    add(
                        &reg.buffer.slice(r.start, r.end - r.start),
                        Scope::new(stage, access, reg.read),
                    );
                }
            });
            if reg.read {
                self.barriers.record_write_span(&reg.buffer);
            }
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
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
        *self.last_rp_draw = None;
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
        *self.last_rp_draw = None;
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
        *self.last_rp_draw = None;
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
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
        *self.last_rp_draw = None;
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
        *self.last_rp_draw = None;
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
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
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
            !add,
        );
        engine.record_signal(self.cmd, &dst.span, add, value);
        *self.resident_heap_bound = None;
        self.retained.slices.push(dst.clone());
        Ok(())
    }

    pub fn barrier(&mut self, barrier: Barrier) -> Result<(), Error> {
        if self.queries.has_pending_reports() && barrier.global_scope() {
            self.flush_pending_queries()?;
        }
        if self.barriers.queue_nvn_barrier(barrier) {
            if self.rp.is_some() {
                self.stats.end_rp_barrier += 1;
                self.end_rp();
                *self.last_rp_draw = None;
            }
            if self.barriers.nvn_barrier(self.cmd, barrier, false) {
                self.stats.nvn_barriers_emitted += 1;
            }
        }
        Ok(())
    }

    pub fn sample_reset(&mut self, samples: &Samples) -> Result<(), Error> {
        if !samples.valid_on(&self.ctx) {
            return Err(Error::WrongDevice);
        }
        if self.queries.should_flush_before_append(&self.ctx, 0, false) {
            self.flush_pending_queries()?;
        }
        self.queries.queue_sample_reset(self.cmd, samples);
        Ok(())
    }

    pub fn sample_report(&mut self, samples: &Samples, dst: &PhysicalSlice) -> Result<(), Error> {
        if !samples.valid_on(&self.ctx) {
            return Err(Error::WrongDevice);
        }
        let dst = dst.slice(0, 16)?;
        if dst.address() % 16 != 0 {
            return Err(Error::Invalid("unaligned NVN timestamp record"));
        }
        if samples.words().overlaps(&dst.span) {
            return Err(Error::Invalid("overlapping sample report destination"));
        }
        let extra =
            self.queries.pending_sample_count(samples) + usize::from(self.ctx.timestamps.is_some());
        if self
            .queries
            .should_flush_before_append(&self.ctx, extra, self.ctx.timestamps.is_some())
        {
            self.flush_pending_queries()?;
        }
        self.queries.queue_sample_report(
            &self.ctx,
            self.cmd,
            samples.engine(),
            samples,
            &dst.span,
        )?;
        self.retained.retain_slice_buffer(&dst);
        Ok(())
    }

    pub fn report_timestamp(&mut self, dst: &PhysicalSlice, top: bool) -> Result<(), Error> {
        let Some(engine) = self.timestamp_engine else {
            return Err(Error::Invalid("NVN timestamp clock not installed"));
        };
        let dst = dst.slice(0, 16)?;
        if dst.address() % 16 != 0 {
            return Err(Error::Invalid("unaligned NVN timestamp record"));
        }
        if self.queries.should_flush_before_append(&self.ctx, 1, true) {
            self.flush_pending_queries()?;
        }
        self.queries.queue_timestamp_report_ref(
            self.cmd,
            engine,
            &dst.span.buffer,
            dst.span.offset,
            dst.span.len,
            top,
        )?;
        self.retained.retain_slice_buffer(&dst);
        Ok(())
    }

    pub fn sample_report_span(
        &mut self,
        samples: &Samples,
        span: &crate::BindingSpan,
        guest: u64,
    ) -> Result<bool, Error> {
        let Some((buf, offset)) = span.resolve_span_ref(self.preparation, guest, 16) else {
            return Ok(false);
        };
        if !samples.valid_on(&self.ctx) {
            return Err(Error::WrongDevice);
        }
        let addr = buf.address + offset;
        if addr % 16 != 0 {
            return Err(Error::Invalid("unaligned NVN timestamp record"));
        }
        let w = samples.words();
        if w.buffer.handle == buf.handle && w.offset < offset + 16 && offset < w.offset + w.len {
            return Err(Error::Invalid("overlapping sample report destination"));
        }
        let extra =
            self.queries.pending_sample_count(samples) + usize::from(self.ctx.timestamps.is_some());
        if self
            .queries
            .should_flush_before_append(&self.ctx, extra, self.ctx.timestamps.is_some())
        {
            self.flush_pending_queries()?;
        }
        self.queries.queue_sample_report_ref(
            &self.ctx,
            self.cmd,
            samples.engine(),
            samples,
            buf,
            offset,
            16,
        )?;
        self.retained.retain_buffer(buf);
        Ok(true)
    }

    pub fn report_timestamp_span(
        &mut self,
        span: &crate::BindingSpan,
        guest: u64,
        top: bool,
    ) -> Result<bool, Error> {
        let Some((buf, offset)) = span.resolve_span_ref(self.preparation, guest, 16) else {
            return Ok(false);
        };
        let Some(engine) = self.timestamp_engine else {
            return Err(Error::Invalid("NVN timestamp clock not installed"));
        };
        if (buf.address + offset) % 16 != 0 {
            return Err(Error::Invalid("unaligned NVN timestamp record"));
        }
        if self.queries.should_flush_before_append(&self.ctx, 1, true) {
            self.flush_pending_queries()?;
        }
        self.queries
            .queue_timestamp_report_ref(self.cmd, engine, buf, offset, 16, top)?;
        self.retained.retain_buffer(buf);
        Ok(true)
    }

    pub fn capture_scene(&mut self, frame: &crate::scene::SceneFrame) -> Result<(), Error> {
        let op = SceneOp::prepare_capture(&self.ctx, frame)?;
        if self.rp.is_some() {
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
        *self.last_rp_draw = None;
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
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
        *self.last_rp_draw = None;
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
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
        *self.last_rp_draw = None;
        if self.barriers.flush_all_pending_order(self.cmd, false) {
            self.stats.nvn_barriers_emitted += 1;
        }
        self.acquire_seed(surface);
        self.barriers.buffer_access(
            self.cmd,
            &read.target,
            Scope::new(P::COPY, A::TRANSFER_WRITE, true),
            true,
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
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
        *self.last_rp_draw = None;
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
            self.stats.end_rp_other += 1;
            self.end_rp();
        }
        *self.last_rp_draw = None;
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
            self.stats.end_rp_other += 1;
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
        admission: &mut predicate::Admission,
        items: Vec<([predicate::PredicateOperand; 2], bool, u64)>,
    ) -> Result<SmallVec<[Arc<Gate>; 16]>, Error> {
        if items.is_empty() {
            return Ok(SmallVec::new());
        }
        let tracing = self.preparation.0.fault.tracing();
        let mut comparisons: SmallVec<[predicate::Comparison; 16]> =
            SmallVec::with_capacity(items.len());
        for (operands, not_equal, guest_address) in items {
            comparisons.push(admission.compare(
                &self.ctx,
                tracing,
                Vec::new(),
                0,
                operands,
                not_equal,
                guest_address,
                None,
            )?);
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
        let all_batchable = comparisons.iter().all(|c| c.batchable());
        if all_batchable {
            let mut raw_reads: Vec<(u16, u64, u64)> = Vec::with_capacity(comparisons.len() * 2);
            for c in &comparisons {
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
        } else {
            self.barriers.buffer_batch(self.cmd, |add| {
                for c in &comparisons {
                    add(c.result(), c.result_scope());
                    for r in c.reads() {
                        add(r, c.read_scope());
                    }
                }
            });
        }
        if comparisons.len() > 1 && all_batchable {
            let engine = comparisons[0].engine().clone();
            let table = engine.batch_data(comparisons.iter().map(|c| c.table_words(0)))?;
            engine.record_batch(
                self.cmd,
                table.buffer.address + table.offset,
                comparisons.len() as u32,
            );
            self.retained.retain_buffer(&table.buffer);
        } else {
            for c in &comparisons {
                c.record(self.cmd);
            }
        }
        let mut pub_barriers = SmallVec::new();
        if all_batchable {
            let pub_scope = comparisons[0].gate().read().scope;
            for s in &result_spans {
                self.barriers
                    .read_only_span(s, pub_scope, &mut pub_barriers);
            }
        } else {
            for c in &comparisons {
                let read = c.gate().read();
                self.barriers
                    .read_only_span(&read.span, read.scope, &mut pub_barriers);
            }
        }
        self.barriers.emit_buffer_barriers(self.cmd, &pub_barriers);
        *self.resident_heap_bound = None;
        if all_batchable {
            for buf in &unique_read_bufs {
                self.retained.retain_buffer(buf);
            }
            for s in &result_spans {
                self.retained.retain_buffer(&s.buffer);
            }
        }
        drop(unique_read_bufs);
        let mut gates = SmallVec::with_capacity(comparisons.len());
        for c in comparisons {
            if !all_batchable {
                for r in c.reads() {
                    self.retained.retain_buffer(&r.buffer);
                }
                self.retained.retain_buffer(&c.result().buffer);
            }
            self.retained.retain_gate(&c.gate);
            gates.push(c.gate);
        }
        self.stats.compare_batches += 1;
        self.stats.compare_items += gates.len() as u32;
        Ok(gates)
    }

    pub fn compare_predicate(
        &mut self,
        admission: &mut predicate::Admission,
        operands: [predicate::PredicateOperand; 2],
        not_equal: bool,
        guest_address: u64,
    ) -> Result<Arc<Gate>, Error> {
        let mut gates =
            self.compare_predicates_batch(admission, vec![(operands, not_equal, guest_address)])?;
        Ok(gates.pop().unwrap())
    }
}
