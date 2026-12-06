//! Keep guest dependency domains until their consuming work. Exact buffer
//! ranges and image roles already carry visibility; an API barrier does not
//! turn unrelated private counter output into an observed result.
use super::{
    outputs::copies,
    rendering::{Command, Cut, Rendering},
};
use crate::{Barrier, commands::Op, context::Context, hazards::Hazards, surface::Transfer};
use ash::vk;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

pub(super) const WORK_NAMES: [&str; 12] = [
    "guest_barriers",
    "primitive_barriers",
    "fragment_barriers",
    "indirect_barriers",
    "cache_barriers",
    "deferred_barriers",
    "dependency_barriers",
    "barrier_scope_ends",
    "unknown_barriers",
    "tiled_actions",
    "tiled_flushes",
    "barrier_readonly_crossings",
];

const ALL_ORDER_BITS: u32 = 7 | 0x08 | 0x10 | 0x20;
const DOMAINS: [u32; 5] = [0x01, 0x06, 0x08, 0x10, 0x20];
// Attachment writes are already ordered per-image by `Images` for texture/shader
// reads (0x10) and do not write vertex/index buffers (0x01). Only fragment-order
// domains (0x06) stay attachment-dirty for in-RP / attachment feedback barriers.
const ATTACHMENT_DOMAIN_INDICES: [usize; 1] = [1]; // 0x06
const FRAMEBUFFER_STAGES: P = P::from_raw(
    P::FRAGMENT_SHADER.as_raw()
        | P::EARLY_FRAGMENT_TESTS.as_raw()
        | P::LATE_FRAGMENT_TESTS.as_raw()
        | P::COLOR_ATTACHMENT_OUTPUT.as_raw(),
);

const GRAPHICS_SHADERS: P = P::from_raw(
    P::VERTEX_SHADER.as_raw()
        | P::TESSELLATION_CONTROL_SHADER.as_raw()
        | P::TESSELLATION_EVALUATION_SHADER.as_raw()
        | P::GEOMETRY_SHADER.as_raw()
        | P::FRAGMENT_SHADER.as_raw()
        | P::TASK_SHADER_EXT.as_raw()
        | P::MESH_SHADER_EXT.as_raw(),
);
const ALL_SHADERS: P = P::from_raw(GRAPHICS_SHADERS.as_raw() | P::COMPUTE_SHADER.as_raw());
const ATTACHMENT_STAGES: P = P::from_raw(
    P::COLOR_ATTACHMENT_OUTPUT.as_raw()
        | P::EARLY_FRAGMENT_TESTS.as_raw()
        | P::LATE_FRAGMENT_TESTS.as_raw(),
);
const ATTACHMENT_WRITE_ACCESS: A =
    A::from_raw(A::COLOR_ATTACHMENT_WRITE.as_raw() | A::DEPTH_STENCIL_ATTACHMENT_WRITE.as_raw());

#[derive(Clone, Copy, Default)]
struct Dirty {
    /// Producer stages that wrote (RAW/WAW) or read (WAR) since the last
    /// barrier covering this domain.
    stages: P,
    /// Write access flags from producers that wrote since the last barrier
    /// covering this domain (empty if only readers ran -> pure WAR).
    access: A,
}

impl Dirty {
    #[inline]
    fn add(&mut self, stages: P, access: A) {
        self.stages |= stages;
        self.access |= access;
    }
}

pub(super) struct Pending {
    order: u32,
    external_ordered: u32,
    storage_dirty_bits: u32,
    dirty: [Dirty; 5],
    pub work: [u64; 12],
}

impl Default for Pending {
    fn default() -> Self {
        copies::reset_thread_cmd();
        Self {
            order: 0,
            external_ordered: 0,
            storage_dirty_bits: 0,
            dirty: [Dirty::default(); 5],
            work: [0; 12],
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        copies::reset_thread_cmd();
    }
}

#[inline]
fn canonical_bits(bits: u32) -> u32 {
    let mut out = bits & ALL_ORDER_BITS;
    if out & 0x06 != 0 {
        out |= 0x06;
    }
    out
}

fn dst_masks(bits: u32, prim_may_write_index: bool, caps: &crate::GpuCaps) -> (P, A) {
    let shaders = crate::texture::shader_stages(caps);
    let has_prim = bits & 0x01 != 0;
    let has_frag = bits & 0x06 != 0;
    let has_indirect = bits & 0x08 != 0;
    let has_tex = bits & 0x10 != 0;
    let has_shader = bits & 0x20 != 0;

    let mut dst = P::empty();
    let mut dst_access = A::empty();
    if has_prim {
        dst |= shaders | P::VERTEX_ATTRIBUTE_INPUT;
        dst_access |= A::SHADER_READ | A::SHADER_WRITE | A::VERTEX_ATTRIBUTE_READ;
        if prim_may_write_index {
            dst |= P::INDEX_INPUT;
            dst_access |= A::INDEX_READ;
        }
    }
    if has_frag {
        dst |= P::FRAGMENT_SHADER
            | P::EARLY_FRAGMENT_TESTS
            | P::LATE_FRAGMENT_TESTS
            | P::COLOR_ATTACHMENT_OUTPUT;
        dst_access |= A::SHADER_READ
            | A::SHADER_WRITE
            | A::COLOR_ATTACHMENT_READ
            | A::COLOR_ATTACHMENT_WRITE
            | A::DEPTH_STENCIL_ATTACHMENT_READ
            | A::DEPTH_STENCIL_ATTACHMENT_WRITE;
    }
    if has_indirect {
        dst |= P::DRAW_INDIRECT | P::INDEX_INPUT | P::VERTEX_ATTRIBUTE_INPUT;
        dst_access |= A::INDIRECT_COMMAND_READ | A::INDEX_READ | A::VERTEX_ATTRIBUTE_READ;
    }
    if has_tex {
        dst |= shaders;
        dst_access |= A::SHADER_SAMPLED_READ | A::SHADER_STORAGE_READ;
    }
    if has_shader {
        dst |= shaders | P::VERTEX_ATTRIBUTE_INPUT;
        dst_access |= A::SHADER_READ | A::SHADER_WRITE | A::UNIFORM_READ | A::VERTEX_ATTRIBUTE_READ;
    }
    (dst, dst_access)
}

impl Pending {
    pub fn mark_external_ordered(&mut self) {
        self.external_ordered = ALL_ORDER_BITS;
    }

    /// Record a hoisted pre-RP transfer whose writes were already published to
    /// all shader/vertex/index/indirect readers via an explicit buffer barrier.
    /// Keeps non-0x06 WAR/WAW execution order for any later storage writer
    /// without re-poisoning `storage_dirty_bits` or `0x06` (`FRAMEBUFFER_STAGES`).
    pub fn record_published_transfer(&mut self) {
        for (i, slot) in self.dirty.iter_mut().enumerate() {
            if i != 1 {
                slot.add(P::COPY, A::empty());
            }
        }
    }

    pub fn has_order(&self) -> bool {
        self.order != 0
    }

    pub fn will_emit(&self, op: &Op) -> bool {
        if self.order == 0 {
            return false;
        }
        let readonly_draw = matches!(op, Op::Launch(l)
            if l.draw().is_some() && !l.shader_storage_writes());
        !(readonly_draw && (self.order & (self.storage_dirty_bits | !self.external_ordered)) == 0)
    }

    #[inline]
    fn dirty_all(&mut self, stages: P, access: A) {
        if stages.is_empty() {
            return;
        }
        for slot in &mut self.dirty {
            slot.add(stages, access);
        }
    }

    #[inline]
    fn dirty_attachment_domains(&mut self, stages: P, access: A) {
        if stages.is_empty() {
            return;
        }
        // `Images` already emits exact per-image barriers for attachment->texture
        // reads (0x10), and attachment writes never modify vertex/index buffers
        // (0x01). Dirty only fragment-order domain (0x06) for framebuffer feedback.
        self.storage_dirty_bits |= 0x06;
        for i in ATTACHMENT_DOMAIN_INDICES {
            self.dirty[i].add(stages, access);
        }
    }

    fn clear_domains(&mut self, bits: u32) {
        self.storage_dirty_bits &= !bits;
        self.external_ordered |= bits;
        for (i, &domain) in DOMAINS.iter().enumerate() {
            if bits & domain != 0 {
                self.dirty[i] = Dirty::default();
            }
        }
    }

    fn src_masks(&self, bits: u32, caps: &crate::GpuCaps) -> (P, A) {
        let shaders = crate::texture::shader_stages(caps);
        let mut src = P::empty();
        let mut src_access = A::empty();

        // Cross-CB domains not yet ordered in this CB stay 100% conservative:
        // prior CB producer stages are unknown here.
        let ext_bits = bits & !self.external_ordered;
        if ext_bits != 0 {
            src |= shaders | P::ALL_TRANSFER;
            src_access |= A::SHADER_STORAGE_WRITE | A::TRANSFER_WRITE;
            if ext_bits & (0x01 | 0x06 | 0x10) != 0 {
                src |= ATTACHMENT_STAGES;
                src_access |= ATTACHMENT_WRITE_ACCESS;
            }
        }

        // Intra-CB producer stages/accesses actually dirtied per domain.
        for (i, &domain) in DOMAINS.iter().enumerate() {
            if bits & domain != 0 {
                src |= self.dirty[i].stages;
                src_access |= self.dirty[i].access;
            }
        }

        // Intersect shader stage bits with device-supported shader stages.
        src &= shaders | !ALL_SHADERS;
        (src, src_access)
    }

    fn flush_bits(
        &mut self,
        bits: u32,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        rendering: &mut Rendering<'_>,
    ) {
        let bits = canonical_bits(bits);
        if bits == 0 {
            return;
        }
        let (src, src_access) = self.src_masks(bits, &ctx.caps);
        if !src.is_empty() {
            let prim_may_write_index =
                (self.storage_dirty_bits & 0x01) != 0 || (0x01 & !self.external_ordered) != 0;
            let (dst, mut dst_access) = dst_masks(bits, prim_may_write_index, &ctx.caps);
            // Pure WAR execution dependency: no writes occurred since the last
            // barrier for these domains, so omit destination cache invalidations.
            if src_access.is_empty() {
                dst_access = A::empty();
            }
            self.emit(ctx, cmd, rendering, src, src_access, dst, dst_access);
        }
        self.clear_domains(bits);
    }

    pub fn queue(
        &mut self,
        barrier: Barrier,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        seen: &mut Hazards,
        rendering: &mut Rendering<'_>,
    ) {
        if let Some(bits) = barrier.guest_bits() {
            self.work[0] += 1;
            self.work[1] += u64::from(bits & 1 != 0);
            self.work[2] += u64::from(bits & 6 != 0);
            self.work[3] += u64::from(bits & 8 != 0);
            self.work[4] += u64::from(bits & 0xf0 != 0);
        }
        if barrier.global_scope() {
            self.work[8] += u64::from(barrier.unknown());
            self.order = 0;
            self.emit(
                ctx,
                cmd,
                rendering,
                P::ALL_COMMANDS,
                A::MEMORY_WRITE,
                P::ALL_COMMANDS,
                A::MEMORY_READ | A::MEMORY_WRITE,
            );
            // Only this full read/write dependency publishes every tracked
            // destination domain. A scoped barrier must not erase hazards.
            seen.clear();
            self.clear_domains(ALL_ORDER_BITS);
            return;
        }
        if let Some(action) = barrier.tiled_action() {
            self.work[9] += 1;
            if (2..=4).contains(&action) {
                self.work[10] += 1;
                let flushed = std::mem::take(&mut self.order) | 0x06 | 0x10;
                self.flush_bits(flushed, ctx, cmd, rendering);
            }
            // Enable and binning controls select a Tegra implementation mode.
            // Vulkan owns native binning; they do not observe memory contents.
            return;
        }
        let bits = barrier.guest_bits().unwrap();
        let relevant = canonical_bits(bits);
        // Only queue domains that still need cross-CB ordering or have
        // dirty intra-CB producers since the last barrier covering them.
        let mut active = 0u32;
        for (i, &domain) in DOMAINS.iter().enumerate() {
            if relevant & domain != 0
                && ((domain & !self.external_ordered) != 0 || !self.dirty[i].stages.is_empty())
            {
                active |= domain;
            }
        }
        self.order |= active;
        self.work[5] += u64::from(active != 0);
        // Texture descriptors are immutable and Vulkan owns depth-cache metadata.
        // Indirect (0x08), texture-invalidate (0x10), and shader-invalidate (0x20)
        // bits are honored whenever cross-CB ordering or intra-CB producers are
        // pending so page-table stores strictly order against subsequent
        // shader/vertex/index/indirect reads.
    }

    pub fn before(
        &mut self,
        op: &Op,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        rendering: &mut Rendering<'_>,
    ) {
        if self.order == 0 {
            return;
        }
        let readonly_draw = matches!(op, Op::Launch(l)
            if l.draw().is_some() && !l.shader_storage_writes());
        if readonly_draw {
            let flush = self.order & (self.storage_dirty_bits | !self.external_ordered);
            if flush == 0 {
                self.work[11] += 1;
                return;
            }
            self.order &= !flush;
            self.flush_bits(flush, ctx, cmd, rendering);
            return;
        }
        self.finish(ctx, cmd, rendering);
    }

    pub fn record(&mut self, op: &Op) {
        match op {
            Op::Launch(launch) => {
                let is_draw = launch.draw().is_some();
                let mut att_stages = P::empty();
                let mut att_access = A::empty();
                let mut img_shader_write = P::empty();
                let mut img_shader_read = P::empty();
                for use_ in launch.image_uses() {
                    let use_shaders = use_.stages & ALL_SHADERS;
                    let use_att = use_.stages & ATTACHMENT_STAGES;
                    if use_.writes() {
                        if !use_att.is_empty() {
                            att_stages |= use_att;
                            att_access |= use_.access & ATTACHMENT_WRITE_ACCESS;
                        }
                        if !use_shaders.is_empty() {
                            img_shader_write |= use_shaders;
                        }
                    } else if !use_shaders.is_empty() {
                        img_shader_read |= use_shaders;
                    }
                }
                let scope_shaders = launch.buffer_scope().scope.stages & ALL_SHADERS;
                if launch.shader_storage_writes() {
                    // `buffer_scope` only lists declared UBO/SSBO stages, not
                    // bindless page-table `STG`/`ATOM` writers. Keep all active
                    // graphics stages for draws so Fragment/Mesh/Task stores are
                    // never dropped from `src_stage_mask`.
                    let write_shaders = if is_draw {
                        GRAPHICS_SHADERS
                    } else {
                        P::COMPUTE_SHADER
                    };
                    self.storage_dirty_bits = ALL_ORDER_BITS;
                    self.dirty_all(write_shaders, A::SHADER_STORAGE_WRITE);
                    self.dirty_attachment_domains(att_stages, att_access);
                } else {
                    // Readonly-storage launches still need WAR execution order
                    // before a subsequent untracked storage writer, without
                    // dirtying `storage_dirty_bits` or emitting cache flushes.
                    let mut read_shaders = scope_shaders | img_shader_read;
                    if read_shaders.is_empty() {
                        read_shaders = if is_draw {
                            P::VERTEX_SHADER | P::FRAGMENT_SHADER
                        } else {
                            P::COMPUTE_SHADER
                        };
                    }
                    for (i, slot) in self.dirty.iter_mut().enumerate() {
                        let s = if i == 1 {
                            read_shaders & FRAMEBUFFER_STAGES
                        } else {
                            read_shaders
                        };
                        slot.add(s, A::empty());
                    }
                    self.dirty_attachment_domains(att_stages, att_access);
                }
            }
            // Buffer transfers and query/timestamp writes can be read via
            // bindless 64-bit page-table `LDG` without `Hazards` edges; keep
            // transfer-write ordering dirty for guest `0x08`/`0x10`/`0x20` barriers.
            Op::Copy { .. }
            | Op::Fill { .. }
            | Op::CopyRegions(_)
            | Op::Timestamp(_)
            | Op::SampleReport(..) => {
                self.storage_dirty_bits = ALL_ORDER_BITS;
                self.dirty_all(P::ALL_TRANSFER, A::TRANSFER_WRITE);
            }
            // Image-only helpers, private predicate ops, and host readbacks carry
            // exact `Hazards`/`Images` edges without writing untracked shader storage.
            Op::Clear(_)
            | Op::ColorMask(_)
            | Op::StencilMask(_)
            | Op::CopyImage(_)
            | Op::ClearTexture(_)
            | Op::InitializeImage(_)
            | Op::Compare(_)
            | Op::SampleBoundary(..)
            | Op::Barrier(_)
            | Op::HostRead(_)
            | Op::HostRaw(_) => {}
            Op::EventSignal(_) | Op::TileTransfer(_) | Op::SampleReduce(_) => {
                self.storage_dirty_bits = ALL_ORDER_BITS;
                self.dirty_all(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE);
            }
            Op::Astc(_) => {
                self.dirty_attachment_domains(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE);
            }
            Op::ReadBlocks(_) => {
                self.storage_dirty_bits = ALL_ORDER_BITS;
                self.dirty_all(P::COPY, A::TRANSFER_WRITE);
            }
            Op::Regions(regions) => {
                if regions.read {
                    self.storage_dirty_bits = ALL_ORDER_BITS;
                    self.dirty_all(P::COPY, A::TRANSFER_WRITE);
                } else {
                    self.dirty_attachment_domains(P::COPY, A::TRANSFER_WRITE);
                }
            }
            Op::Image(copy) => {
                if copy.transfer == Transfer::Read {
                    self.storage_dirty_bits = ALL_ORDER_BITS;
                    self.dirty_all(P::COPY, A::TRANSFER_WRITE);
                } else {
                    self.dirty_attachment_domains(P::COPY, A::TRANSFER_WRITE);
                }
            }
            Op::Scene(_) => {
                self.storage_dirty_bits = ALL_ORDER_BITS;
                self.dirty_all(
                    ALL_SHADERS | P::ALL_TRANSFER,
                    A::SHADER_STORAGE_WRITE | A::TRANSFER_WRITE,
                );
                self.dirty_attachment_domains(ATTACHMENT_STAGES, ATTACHMENT_WRITE_ACCESS);
            }
        }
    }

    pub fn finish(&mut self, ctx: &Context, cmd: vk::CommandBuffer, rendering: &mut Rendering<'_>) {
        if self.order == 0 {
            return;
        }
        let bits = std::mem::take(&mut self.order);
        self.flush_bits(bits, ctx, cmd, rendering);
    }

    fn emit(
        &mut self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        rendering: &mut Rendering<'_>,
        src: P,
        src_access: A,
        dst: P,
        dst_access: A,
    ) {
        self.work[6] += 1;
        // With VK_KHR_dynamic_rendering_local_read, pure framebuffer-space
        // BY_REGION memory barriers are legal inside vkCmdBeginRendering
        // (VUID-vkCmdPipelineBarrier2-dependencyFlags-07891 / 09556).
        let in_rp_local = rendering.active()
            && ctx.caps.dynamic_rendering_local_read
            && FRAMEBUFFER_STAGES.contains(src)
            && FRAMEBUFFER_STAGES.contains(dst);
        if !in_rp_local {
            self.work[7] += u64::from(rendering.active());
            rendering.end(ctx, cmd, Cut::Command(Command::Barrier));
        }
        let memory = [vk::MemoryBarrier2::default()
            .src_stage_mask(src)
            .dst_stage_mask(dst)
            .src_access_mask(src_access)
            .dst_access_mask(dst_access)];
        let mut dep = vk::DependencyInfo::default().memory_barriers(&memory);
        if in_rp_local {
            dep = dep.dependency_flags(vk::DependencyFlags::BY_REGION);
        }
        unsafe {
            ctx.vk.cmd_pipeline_barrier2(cmd, &dep);
        }
    }
}
