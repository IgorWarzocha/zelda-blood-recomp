//! Per-CB physical buffer and image barrier tracker for direct Vulkan recording.
use crate::{
    Error, PhysicalSlice, Surface, TextureRegion,
    allocation::{Span, host_import},
    context::Context,
    hazards::{Hazards, Scope},
    readback,
    texture::{aspects, image_all_stages, shader_stages},
};
use ash::vk::{self, AccessFlags2 as A, Handle, ImageLayout as L, PipelineStageFlags2 as P};
use smallvec::SmallVec;
use std::{
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
    sync::Arc,
};

#[derive(Default)]
struct FastImageHasher(u64);

impl Hasher for FastImageHasher {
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
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

const ALL_ORDER_BITS: u32 = 0x01 | 0x06 | 0x08 | 0x10 | 0x20 | 0x80;
const ORDER_DOMAINS: [(usize, u32); 6] = [
    (0, 0x01),
    (1, 0x06),
    (2, 0x08),
    (3, 0x10),
    (4, 0x20),
    (5, 0x80),
];

const FRAMEBUFFER_STAGES: P = P::from_raw(
    P::FRAGMENT_SHADER.as_raw()
        | P::EARLY_FRAGMENT_TESTS.as_raw()
        | P::LATE_FRAGMENT_TESTS.as_raw()
        | P::COLOR_ATTACHMENT_OUTPUT.as_raw(),
);

pub(crate) type RpWrittenAttachment = (vk::Image, vk::ImageAspectFlags, P, A);

#[derive(Clone, Copy)]
struct ImageState {
    image: vk::Image,
    format_aspects: vk::ImageAspectFlags,
    written_stages: P,
    written_access: A,
    read_stages: P,
    sampled_visible_stages: P,
}

#[derive(Default)]
struct HostWrites {
    imported: bool,
    sparse: Vec<Span>,
}

impl HostWrites {
    fn include(&mut self, span: &Span) {
        if span.len == 0 {
            return;
        }
        if span.buffer.memory.is_host_imported() || span.buffer.raw_host.is_some() {
            self.imported = true;
        }
        if host_import::has_unbacked_sparse_pools() && span.buffer.memory.owns_buffer_handle() {
            self.sparse.push(span.clone());
        }
    }
}

pub(crate) struct DirectBarriers {
    ctx: Arc<Context>,
    all_shader_stages: P,
    hazards: Hazards,
    images: HashMap<u64, ImageState, BuildHasherDefault<FastImageHasher>>,
    dirty_domains: [P; 6],
    pending_order: u32,
    dirty_storage_bits: u32,
    external_ordered: u32,
    transfer_writes: bool,
    host_writes: HostWrites,
    has_unreleased_sampled: bool,
    has_unflushed_fb_write: bool,
}

impl DirectBarriers {
    pub(crate) fn new(ctx: Arc<Context>) -> Self {
        let all_shader_stages = shader_stages(&ctx.caps);
        Self {
            ctx,
            all_shader_stages,
            hazards: Hazards::default(),
            images: HashMap::with_capacity_and_hasher(32, BuildHasherDefault::default()),
            dirty_domains: [P::empty(); 6],
            pending_order: 0,
            dirty_storage_bits: 0,
            external_ordered: 0,
            transfer_writes: false,
            host_writes: HostWrites::default(),
            has_unreleased_sampled: false,
            has_unflushed_fb_write: false,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.hazards.clear();
        self.images.clear();
        self.dirty_domains = [P::empty(); 6];
        self.pending_order = 0;
        self.dirty_storage_bits = 0;
        self.external_ordered = 0;
        self.transfer_writes = false;
        self.host_writes.imported = false;
        self.has_unreleased_sampled = false;
        self.has_unflushed_fb_write = false;
        self.host_writes.sparse.clear();
    }

    pub(crate) fn has_unreleased_sampled_for(&self, need_stages: P) -> bool {
        if !self.has_unreleased_sampled || need_stages.is_empty() {
            return false;
        }
        self.images.values().any(|s| {
            !s.written_stages.is_empty() && !s.sampled_visible_stages.contains(need_stages)
        })
    }

    pub(crate) fn has_unreleased_sampled_excluding(
        &self,
        exclude_images: &[vk::Image],
        need_stages: P,
    ) -> bool {
        if !self.has_unreleased_sampled || need_stages.is_empty() {
            return false;
        }
        self.images.values().any(|s| {
            !s.written_stages.is_empty()
                && !s.sampled_visible_stages.contains(need_stages)
                && !exclude_images.contains(&s.image)
        })
    }

    pub(crate) fn recompute_unreleased_sampled(&mut self) {
        if self.has_unreleased_sampled {
            self.has_unreleased_sampled = self.images.values().any(|s| {
                !s.written_stages.is_empty()
                    && !s.sampled_visible_stages.contains(self.all_shader_stages)
            });
        }
    }

    pub(crate) fn note_global_write(&mut self, stages: P) {
        self.dirty_storage_bits = ALL_ORDER_BITS;
        for d in &mut self.dirty_domains {
            *d |= stages;
        }
    }

    pub(crate) fn record_shader_write_slices(&mut self, slices: &[PhysicalSlice]) {
        if !host_import::has_unbacked_sparse_pools() {
            return;
        }
        for slice in slices {
            if slice.writable {
                self.record_write_span(&slice.span);
            }
        }
    }

    pub(crate) fn flush_for_event_signal(&mut self, cmd: vk::CommandBuffer) {
        self.flush_sampled_writes(cmd, false);
        let mut src_stages = self
            .dirty_domains
            .iter()
            .copied()
            .fold(P::empty(), |a, b| a | b);
        if self.transfer_writes {
            src_stages |= P::ALL_TRANSFER;
        }
        if !src_stages.is_empty() {
            let all = image_all_stages(&self.ctx.caps);
            let mem = [vk::MemoryBarrier2::default()
                .src_stage_mask(src_stages)
                .src_access_mask(
                    A::SHADER_STORAGE_WRITE
                        | A::TRANSFER_WRITE
                        | A::COLOR_ATTACHMENT_WRITE
                        | A::DEPTH_STENCIL_ATTACHMENT_WRITE,
                )
                .dst_stage_mask(all)
                .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)];
            unsafe {
                self.ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().memory_barriers(&mem),
                );
            }
            self.dirty_domains = [P::empty(); 6];
            self.transfer_writes = false;
        }
        self.has_unflushed_fb_write = false;
    }

    pub(crate) fn note_transfer_write(&mut self) {
        self.transfer_writes = true;
        self.dirty_storage_bits = ALL_ORDER_BITS;
    }

    pub(crate) fn has_transfer_writes(&self) -> bool {
        self.transfer_writes
    }

    pub(crate) fn flush_transfer_writes(&mut self, cmd: vk::CommandBuffer) {
        if !self.transfer_writes {
            return;
        }
        let shaders = crate::texture::shader_stages(&self.ctx.caps);
        let dst_stages = P::VERTEX_INPUT
            | P::VERTEX_ATTRIBUTE_INPUT
            | P::INDEX_INPUT
            | P::DRAW_INDIRECT
            | P::CONDITIONAL_RENDERING_EXT
            | shaders;
        let mem = [vk::MemoryBarrier2::default()
            .src_stage_mask(P::ALL_TRANSFER)
            .src_access_mask(A::TRANSFER_WRITE)
            .dst_stage_mask(dst_stages)
            .dst_access_mask(
                A::VERTEX_ATTRIBUTE_READ
                    | A::INDEX_READ
                    | A::INDIRECT_COMMAND_READ
                    | A::CONDITIONAL_RENDERING_READ_EXT
                    | A::UNIFORM_READ
                    | A::SHADER_STORAGE_READ,
            )];
        unsafe {
            self.ctx
                .vk
                .cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().memory_barriers(&mem));
        }
        self.hazards.mark_transfer_writes_visible(dst_stages);
        self.transfer_writes = false;
    }

    pub(crate) fn record_write_span(&mut self, span: &Span) {
        self.host_writes.include(span);
    }

    pub(crate) fn note_writes_host_imported(&mut self) {
        if host_import::has_live_slabs() {
            self.host_writes.imported = true;
        }
    }

    pub(crate) fn ensure_sparse_backed_and_sync(&mut self) -> Result<(), Error> {
        let writes = &mut self.host_writes.sparse;
        if writes.is_empty() && !host_import::has_unbacked_sparse_pools() {
            return Ok(());
        }
        for w in writes.drain(..) {
            host_import::ensure_buffer_backed(&w.buffer, w.offset, w.len)?;
        }
        host_import::sync_sparse_pools(&self.ctx)
    }

    pub(crate) fn finish_batch(&mut self, cmd: vk::CommandBuffer) {
        if self.host_writes.imported {
            readback::raw_visibility(&self.ctx, cmd);
            self.host_writes.imported = false;
        }
    }

    pub(crate) fn buffer_access(&mut self, cmd: vk::CommandBuffer, span: &Span, scope: Scope) {
        if span.len != 0 {
            self.buffer_batch(cmd, |add| add(span, scope));
        }
    }

    pub(crate) fn buffer_batch(
        &mut self,
        cmd: vk::CommandBuffer,
        visit: impl FnMut(&mut dyn FnMut(&Span, Scope)),
    ) {
        let barriers = self
            .hazards
            .access(visit, |span| self.host_writes.include(span));
        self.emit_buffer_barriers(cmd, &barriers);
    }

    pub(crate) fn read_only_span(
        &mut self,
        span: &Span,
        scope: Scope,
        out: &mut SmallVec<[vk::BufferMemoryBarrier2<'static>; 4]>,
    ) {
        self.hazards.read_only_span(span, scope, out);
    }

    pub(crate) fn read_only_batch(
        &mut self,
        spans: &[blood_ffi::hazards::SpanScope],
        out: &mut SmallVec<[vk::BufferMemoryBarrier2<'static>; 4]>,
    ) {
        self.hazards.read_only_batch(spans, out);
    }

    pub(crate) fn emit_buffer_barriers(
        &self,
        cmd: vk::CommandBuffer,
        barriers: &[vk::BufferMemoryBarrier2<'static>],
    ) {
        if !barriers.is_empty() {
            unsafe {
                self.ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(barriers),
                );
            }
        }
    }

    /// Flush all image subresources with unreleased writes to shader sampling/storage reads.
    /// Must be called outside/before RP open or compute dispatch for direct heap visibility.
    pub(crate) fn flush_sampled_writes(&mut self, cmd: vk::CommandBuffer, in_rp: bool) -> bool {
        self.flush_sampled_writes_for(cmd, in_rp, self.all_shader_stages, &[])
    }

    pub(crate) fn flush_sampled_writes_for(
        &mut self,
        cmd: vk::CommandBuffer,
        in_rp: bool,
        dst_stages: P,
        exclude_images: &[vk::Image],
    ) -> bool {
        let mut barriers: SmallVec<[vk::ImageMemoryBarrier2<'static>; 16]> = SmallVec::new();
        let (added, by_region) =
            self.flush_sampled_writes_for_collect(in_rp, dst_stages, exclude_images, &mut barriers);
        if added {
            let mut dep = vk::DependencyInfo::default().image_memory_barriers(&barriers);
            if in_rp && by_region {
                dep = dep.dependency_flags(vk::DependencyFlags::BY_REGION);
            }
            unsafe { self.ctx.vk.cmd_pipeline_barrier2(cmd, &dep) };
        }
        added
    }

    pub(crate) fn flush_sampled_writes_for_collect(
        &mut self,
        in_rp: bool,
        dst_stages: P,
        exclude_images: &[vk::Image],
        out: &mut SmallVec<[vk::ImageMemoryBarrier2<'static>; 16]>,
    ) -> (bool, bool) {
        if !self.has_unreleased_sampled || dst_stages.is_empty() {
            return (false, true);
        }
        let dst_access = A::SHADER_SAMPLED_READ | A::SHADER_STORAGE_READ;
        let local_read = self.ctx.caps.dynamic_rendering_local_read;
        let start_len = out.len();
        let mut by_region = in_rp && local_read;
        let mut any_left = false;
        let all_shaders = self.all_shader_stages;
        for state in self.images.values_mut() {
            if state.written_stages.is_empty() {
                state.sampled_visible_stages = all_shaders;
                continue;
            }
            let missing = dst_stages & !state.sampled_visible_stages;
            if missing.is_empty() {
                any_left |= !state.sampled_visible_stages.contains(all_shaders);
                continue;
            }
            if exclude_images.contains(&state.image) {
                any_left = true;
                continue;
            }
            let sub_in_fb = (state.written_stages & !FRAMEBUFFER_STAGES).is_empty()
                && (missing & !FRAMEBUFFER_STAGES).is_empty();
            if in_rp && (!local_read || !sub_in_fb) {
                any_left = true;
                continue;
            }
            by_region &= sub_in_fb;
            out.push(
                vk::ImageMemoryBarrier2::default()
                    .image(state.image)
                    .subresource_range(
                        vk::ImageSubresourceRange::default()
                            .aspect_mask(state.format_aspects)
                            .base_mip_level(0)
                            .level_count(vk::REMAINING_MIP_LEVELS)
                            .base_array_layer(0)
                            .layer_count(vk::REMAINING_ARRAY_LAYERS),
                    )
                    .old_layout(L::GENERAL)
                    .new_layout(L::GENERAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .src_stage_mask(state.written_stages)
                    .src_access_mask(state.written_access)
                    .dst_stage_mask(missing)
                    .dst_access_mask(dst_access),
            );
            state.sampled_visible_stages |= missing;
            state.read_stages |= missing;
            any_left |= !state.sampled_visible_stages.contains(all_shaders);
        }
        self.has_unreleased_sampled = any_left;
        (out.len() > start_len, by_region)
    }

    pub(crate) fn emit_image_barriers(
        &self,
        cmd: vk::CommandBuffer,
        barriers: &[vk::ImageMemoryBarrier2<'static>],
    ) {
        if !barriers.is_empty() {
            unsafe {
                self.ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(barriers),
                );
            }
        }
    }

    pub(crate) fn image_access(
        &mut self,
        cmd: vk::CommandBuffer,
        surface: &Surface,
        level: u32,
        layer: u32,
        dst_stages: P,
        dst_access: A,
        write: bool,
        in_rp: bool,
    ) {
        let mut barriers: SmallVec<[vk::ImageMemoryBarrier2<'static>; 16]> = SmallVec::new();
        let by_region = self.image_access_collect(
            surface,
            level,
            layer,
            dst_stages,
            dst_access,
            write,
            in_rp,
            false,
            &mut barriers,
        );
        if !barriers.is_empty() {
            let mut dep = vk::DependencyInfo::default().image_memory_barriers(&barriers);
            if by_region {
                dep = dep.dependency_flags(vk::DependencyFlags::BY_REGION);
            }
            unsafe { self.ctx.vk.cmd_pipeline_barrier2(cmd, &dep) };
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn image_access_rp_collect(
        &mut self,
        surface: &Surface,
        level: u32,
        layer: u32,
        dst_stages: P,
        dst_access: A,
        write: bool,
        out: &mut SmallVec<[vk::ImageMemoryBarrier2<'static>; 16]>,
    ) {
        if write {
            self.has_unflushed_fb_write = true;
        }
        let _ = self.image_access_collect(
            surface, level, layer, dst_stages, dst_access, write, false, true, out,
        );
    }

    pub(crate) fn storage_images_need_barrier(
        &self,
        images: &[crate::StorageImageBinding],
        stages: P,
    ) -> bool {
        images.iter().any(|img| {
            let surface = img.view.surface();
            if img.write || surface.pending_seed().is_some() {
                return true;
            }
            let key = surface.0.handle.as_raw();
            self.images
                .get(&key)
                .is_some_and(|e| !e.written_stages.is_empty() && !e.read_stages.contains(stages))
        })
    }

    pub(crate) fn note_storage_reads(&mut self, images: &[crate::StorageImageBinding], stages: P) {
        let all_shaders = self.all_shader_stages;
        for img in images {
            debug_assert!(!img.write);
            let surface = img.view.surface();
            let key = surface.0.handle.as_raw();
            let entry = self.images.entry(key).or_insert(ImageState {
                image: surface.0.handle,
                format_aspects: aspects(surface.0.format),
                written_stages: P::empty(),
                written_access: A::empty(),
                read_stages: P::empty(),
                sampled_visible_stages: all_shaders,
            });
            entry.read_stages |= stages;
        }
    }

    pub(crate) fn storage_access_collect(
        &mut self,
        image: &crate::StorageImageBinding,
        stages: P,
        out: &mut SmallVec<[vk::ImageMemoryBarrier2<'static>; 16]>,
    ) {
        let access = if image.write {
            A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE
        } else {
            A::SHADER_STORAGE_READ
        };
        self.image_access_collect(
            image.view.surface(),
            image.view.info().levels.start,
            image.view.info().layers.start,
            stages,
            access,
            image.write,
            false,
            false,
            out,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn image_access_collect(
        &mut self,
        surface: &Surface,
        _level: u32,
        _layer: u32,
        dst_stages: P,
        dst_access: A,
        write: bool,
        in_rp: bool,
        defer_sampled_release: bool,
        out: &mut SmallVec<[vk::ImageMemoryBarrier2<'static>; 16]>,
    ) -> bool {
        let format_aspects = aspects(surface.0.format);
        let key = surface.0.handle.as_raw();
        let all_shaders = self.all_shader_stages;
        let entry = self.images.entry(key).or_insert(ImageState {
            image: surface.0.handle,
            format_aspects,
            written_stages: P::empty(),
            written_access: A::empty(),
            read_stages: P::empty(),
            sampled_visible_stages: all_shaders,
        });
        // Until the first local writer, direct-heap reads have no per-image
        // record. A preceding batch released its writes for shader reads,
        // not overwrites. Order both on the actual storage destination.
        let first_store =
            dst_access.contains(A::SHADER_STORAGE_WRITE) && entry.written_stages.is_empty();
        let need_sync = if write {
            first_store || !entry.written_stages.is_empty() || !entry.read_stages.is_empty()
        } else {
            !entry.written_stages.is_empty() && !entry.read_stages.contains(dst_stages)
        };
        let mut by_region = false;
        if need_sync {
            let (src_stages, src_access) = if first_store {
                (
                    image_all_stages(&self.ctx.caps),
                    crate::texture::IMAGE_WRITE_ACCESS,
                )
            } else {
                (
                    entry.written_stages | entry.read_stages,
                    entry.written_access,
                )
            };
            by_region = in_rp
                && self.ctx.caps.dynamic_rendering_local_read
                && (src_stages & !FRAMEBUFFER_STAGES).is_empty()
                && (dst_stages & !FRAMEBUFFER_STAGES).is_empty();
            out.push(
                vk::ImageMemoryBarrier2::default()
                    .image(entry.image)
                    .subresource_range(
                        vk::ImageSubresourceRange::default()
                            .aspect_mask(entry.format_aspects)
                            .base_mip_level(0)
                            .level_count(vk::REMAINING_MIP_LEVELS)
                            .base_array_layer(0)
                            .layer_count(vk::REMAINING_ARRAY_LAYERS),
                    )
                    .old_layout(L::GENERAL)
                    .new_layout(L::GENERAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .src_stage_mask(src_stages)
                    .src_access_mask(src_access)
                    .dst_stage_mask(dst_stages)
                    .dst_access_mask(dst_access),
            );
            if write {
                entry.written_stages = P::empty();
                entry.written_access = A::empty();
                entry.read_stages = P::empty();
            }
        }
        if write {
            entry.written_stages |= dst_stages;
            entry.written_access |= dst_access;
            if defer_sampled_release {
                entry.sampled_visible_stages = all_shaders;
            } else {
                entry.sampled_visible_stages = P::empty();
                self.has_unreleased_sampled = true;
            }
        } else {
            entry.read_stages |= dst_stages;
        }
        by_region
    }

    pub(crate) fn release_rp_writes(&mut self, written: &[RpWrittenAttachment]) {
        if !written.is_empty() {
            self.has_unflushed_fb_write = true;
        }
        for &(image, format_aspects, stages, access) in written {
            let entry = self.images.entry(image.as_raw()).or_insert(ImageState {
                image,
                format_aspects,
                written_stages: P::empty(),
                written_access: A::empty(),
                read_stages: P::empty(),
                sampled_visible_stages: P::empty(),
            });
            entry.written_stages |= stages;
            entry.written_access |= access;
            entry.sampled_visible_stages = P::empty();
            self.has_unreleased_sampled = true;
        }
    }

    pub(crate) fn image_region_access(
        &mut self,
        cmd: vk::CommandBuffer,
        surface: &Surface,
        region: TextureRegion,
        dst_stages: P,
        dst_access: A,
        write: bool,
        in_rp: bool,
    ) {
        self.image_access(
            cmd,
            surface,
            region.level,
            region.layer,
            dst_stages,
            dst_access,
            write,
            in_rp,
        );
    }

    /// Accumulate a guest barrier cleanly instead of breaking an open render pass.
    /// Returns `true` only for global-scope barriers that must execute immediately.
    pub(crate) fn queue_nvn_barrier(&mut self, barrier: crate::Barrier) -> bool {
        if barrier.global_scope() {
            return true;
        }
        let mut bits = match barrier.tiled_action() {
            Some(2..=4) => 0x06 | 0x10,
            Some(_) => return false,
            None => barrier.guest_bits().unwrap_or(0),
        };
        if bits & 0x06 != 0 {
            bits |= 0x06;
        }
        self.pending_order |= bits & ALL_ORDER_BITS;
        false
    }

    fn active_order_bits(
        &self,
        mut bits: u32,
        need_sampled_stages: P,
        exclude_sampled_imgs: &[vk::Image],
    ) -> u32 {
        if bits & 0x06 != 0 {
            bits |= 0x06;
        }
        let mut active = 0u32;
        for (idx, dom) in ORDER_DOMAINS {
            let b = bits & dom;
            if b == 0 {
                continue;
            }
            let needs_sync = (b & !self.external_ordered) != 0
                || !self.dirty_domains[idx].is_empty()
                || self.transfer_writes
                || ((dom & (0x06 | 0x80)) != 0 && self.has_unflushed_fb_write)
                || (dom == 0x10
                    && self.has_unreleased_sampled_excluding(
                        exclude_sampled_imgs,
                        need_sampled_stages,
                    ));
            if needs_sync {
                active |= b;
            }
        }
        active
    }

    pub(crate) fn pending_for_draw(
        &self,
        is_storage_writer: bool,
        sampled_stages: P,
        exclude_sampled_imgs: &[vk::Image],
    ) -> (u32, bool) {
        if self.pending_order == 0 {
            return (0, false);
        }
        let check_sampled = if sampled_stages.is_empty() {
            self.all_shader_stages
        } else {
            sampled_stages
        };
        let cand = if is_storage_writer {
            self.pending_order
        } else {
            let mut ro_mask = self.dirty_storage_bits | !self.external_ordered;
            if self.has_unflushed_fb_write {
                ro_mask |= 0x06 | 0x80;
            }
            if !sampled_stages.is_empty()
                && self.has_unreleased_sampled_excluding(exclude_sampled_imgs, sampled_stages)
            {
                ro_mask |= 0x10;
            }
            self.pending_order & ro_mask
        };
        let active = self.active_order_bits(cand, check_sampled, exclude_sampled_imgs);
        if active == 0 {
            return (0, false);
        }
        if !self.ctx.caps.dynamic_rendering_local_read {
            return (active, true);
        }
        if (active & !(0x06 | 0x80)) != 0 || self.transfer_writes {
            return (active, true);
        }
        let ext_fb = (active & !self.external_ordered) != 0;
        let src = (if active & 0x06 != 0 {
            self.dirty_domains[1]
        } else {
            P::empty()
        }) | (if active & 0x80 != 0 {
            self.dirty_domains[5]
        } else {
            P::empty()
        });
        let needs_rp_end = ext_fb || !(src & !FRAMEBUFFER_STAGES).is_empty();
        (active, needs_rp_end)
    }

    pub(crate) fn emit_order_bits(
        &mut self,
        cmd: vk::CommandBuffer,
        mut bits: u32,
        in_rp: bool,
        sampled_stages: P,
        exclude_sampled_imgs: &[vk::Image],
    ) -> bool {
        if bits == 0 {
            return false;
        }
        if bits & 0x06 != 0 {
            bits |= 0x06;
        }
        bits &= ALL_ORDER_BITS;
        let local_read = self.ctx.caps.dynamic_rendering_local_read;
        let shaders = self.all_shader_stages;
        let sampled_flushed = if bits & 0x10 != 0 {
            self.flush_sampled_writes_for(
                cmd,
                in_rp,
                if sampled_stages.is_empty() {
                    self.all_shader_stages
                } else {
                    sampled_stages
                },
                exclude_sampled_imgs,
            )
        } else {
            false
        };
        let mut dst_stages = P::empty();
        let mut dst_access = A::empty();
        let mut src_stages = P::empty();
        let mut src_access = A::empty();
        let ext_bits = bits & !self.external_ordered;
        if ext_bits != 0 {
            src_stages |= shaders | P::ALL_TRANSFER;
            src_access |= A::SHADER_STORAGE_WRITE | A::TRANSFER_WRITE;
            if ext_bits & (0x01 | 0x06 | 0x10 | 0x80) != 0 {
                src_stages |=
                    P::COLOR_ATTACHMENT_OUTPUT | P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS;
                src_access |= A::COLOR_ATTACHMENT_WRITE | A::DEPTH_STENCIL_ATTACHMENT_WRITE;
            }
        }
        if bits & 0x01 != 0 {
            src_stages |= self.dirty_domains[0];
            dst_stages |= P::VERTEX_INPUT | P::INDEX_INPUT | shaders;
            dst_access |= A::VERTEX_ATTRIBUTE_READ | A::INDEX_READ | A::UNIFORM_READ;
        }
        if bits & 0x06 != 0 {
            src_stages |= self.dirty_domains[1];
            dst_stages |= P::FRAGMENT_SHADER
                | P::EARLY_FRAGMENT_TESTS
                | P::LATE_FRAGMENT_TESTS
                | P::COLOR_ATTACHMENT_OUTPUT;
            dst_access |= A::COLOR_ATTACHMENT_READ
                | A::COLOR_ATTACHMENT_WRITE
                | A::DEPTH_STENCIL_ATTACHMENT_READ
                | A::DEPTH_STENCIL_ATTACHMENT_WRITE
                | A::SHADER_SAMPLED_READ
                | A::SHADER_STORAGE_READ;
        }
        if bits & 0x08 != 0 {
            src_stages |= self.dirty_domains[2];
            dst_stages |=
                P::DRAW_INDIRECT | P::CONDITIONAL_RENDERING_EXT | P::COPY | P::COMPUTE_SHADER;
            dst_access |= A::INDIRECT_COMMAND_READ
                | A::CONDITIONAL_RENDERING_READ_EXT
                | A::TRANSFER_READ
                | A::SHADER_STORAGE_READ;
        }
        if bits & 0x10 != 0 {
            src_stages |= self.dirty_domains[3];
            dst_stages |= shaders;
            dst_access |= A::SHADER_SAMPLED_READ | A::SHADER_STORAGE_READ;
        }
        if bits & 0x20 != 0 {
            src_stages |= self.dirty_domains[4];
            dst_stages |= shaders | P::COPY;
            dst_access |= A::SHADER_STORAGE_READ
                | A::SHADER_STORAGE_WRITE
                | A::UNIFORM_READ
                | A::TRANSFER_READ;
        }
        if bits & 0x80 != 0 {
            src_stages |= self.dirty_domains[5];
            dst_stages |= P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS;
            dst_access |= A::DEPTH_STENCIL_ATTACHMENT_READ | A::DEPTH_STENCIL_ATTACHMENT_WRITE;
        }
        let had_transfer_writes = self.transfer_writes;
        if had_transfer_writes {
            src_stages |= P::ALL_TRANSFER;
            src_access |= A::TRANSFER_WRITE;
        }
        if (bits & (0x06 | 0x80)) != 0 && self.has_unflushed_fb_write {
            src_stages |= FRAMEBUFFER_STAGES;
            src_access |= A::COLOR_ATTACHMENT_WRITE | A::DEPTH_STENCIL_ATTACHMENT_WRITE;
        }
        if self.dirty_storage_bits != 0 {
            src_access |= A::SHADER_STORAGE_WRITE;
        }
        let mut emitted = false;
        if !src_stages.is_empty() && !dst_stages.is_empty() {
            let by_region = in_rp
                && local_read
                && (src_stages & !FRAMEBUFFER_STAGES).is_empty()
                && (dst_stages & !FRAMEBUFFER_STAGES).is_empty();
            let mem = [vk::MemoryBarrier2::default()
                .src_stage_mask(src_stages)
                .src_access_mask(src_access)
                .dst_stage_mask(dst_stages)
                .dst_access_mask(dst_access)];
            let mut dep = vk::DependencyInfo::default().memory_barriers(&mem);
            if by_region {
                dep = dep.dependency_flags(vk::DependencyFlags::BY_REGION);
            }
            unsafe { self.ctx.vk.cmd_pipeline_barrier2(cmd, &dep) };
            emitted = true;
            for (i, dom) in ORDER_DOMAINS {
                if bits & dom != 0 {
                    self.dirty_domains[i] = P::empty();
                }
            }
            self.dirty_storage_bits &= !bits;
            self.external_ordered |= bits;
            if (bits & (0x06 | 0x80)) != 0 {
                self.has_unflushed_fb_write = false;
            }
            if had_transfer_writes && (bits & 0x01 != 0) && (bits & 0x08 != 0) && (bits & 0x20 != 0)
            {
                self.transfer_writes = false;
            }
        }
        self.pending_order &= !bits;
        emitted || sampled_flushed
    }

    pub(crate) fn flush_all_pending_order(&mut self, cmd: vk::CommandBuffer, in_rp: bool) -> bool {
        let bits = self.pending_order;
        if bits == 0 {
            return false;
        }
        self.emit_order_bits(cmd, bits, in_rp, P::empty(), &[])
    }

    /// Flush only pending guest order bits relevant to compute dispatches
    /// (leaving graphics-only framebuffer/depth bits `0x06`/`0x80` and
    /// unused sampled-texture `0x10` for subsequent draws).
    pub(crate) fn flush_compute_pending_order(
        &mut self,
        cmd: vk::CommandBuffer,
        need_sampled: P,
    ) -> bool {
        let mask = 0x01 | 0x08 | 0x20 | if need_sampled.is_empty() { 0 } else { 0x10 };
        let bits = self.pending_order & mask;
        if bits == 0 {
            return false;
        }
        self.emit_order_bits(cmd, bits, false, need_sampled, &[])
    }

    pub(crate) fn flush_fb_pending_order(&mut self, cmd: vk::CommandBuffer, in_rp: bool) -> bool {
        let bits = self.pending_order & (0x06 | 0x80);
        if bits == 0 {
            return false;
        }
        self.emit_order_bits(cmd, bits, in_rp, P::empty(), &[])
    }

    pub(crate) fn nvn_barrier(
        &mut self,
        cmd: vk::CommandBuffer,
        barrier: crate::Barrier,
        in_rp: bool,
    ) -> bool {
        let all = image_all_stages(&self.ctx.caps);
        if barrier.global_scope() {
            self.flush_sampled_writes(cmd, in_rp);
            let mem = [vk::MemoryBarrier2::default()
                .src_stage_mask(all)
                .src_access_mask(A::MEMORY_WRITE)
                .dst_stage_mask(all)
                .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)];
            unsafe {
                self.ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().memory_barriers(&mem),
                );
            }
            self.dirty_domains = [P::empty(); 6];
            self.pending_order = 0;
            self.dirty_storage_bits = 0;
            self.external_ordered = ALL_ORDER_BITS;
            self.transfer_writes = false;
            self.has_unflushed_fb_write = false;
            return true;
        }
        let mut bits = match barrier.tiled_action() {
            Some(2..=4) => 0x06 | 0x10,
            Some(_) => return false,
            None => barrier.guest_bits().unwrap_or(0),
        };
        if bits == 0 {
            return false;
        }
        if bits & 0x06 != 0 {
            bits |= 0x06;
        }
        self.emit_order_bits(cmd, bits | self.pending_order, in_rp, P::empty(), &[])
    }
}
