//! Keep guest dependency domains until their consuming work. Exact buffer
//! ranges and image roles already carry visibility; an API barrier does not
//! turn unrelated private counter output into an observed result.
use super::rendering::{Command, Cut, Rendering};
use crate::{Barrier, commands::Op, context::Context, hazards::Hazards};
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

#[derive(Default)]
pub(super) struct Pending {
    order: u32,
    external_ordered: u32,
    storage_dirty_bits: u32,
    pub work: [u64; 12],
}

fn barrier_masks(bits: u32, caps: &crate::GpuCaps) -> (P, A, P, A) {
    let shaders = crate::texture::shader_stages(caps);
    let has_prim = bits & 0x01 != 0;
    let has_frag = bits & 0x06 != 0;
    let has_indirect = bits & 0x08 != 0;
    let has_tex = bits & 0x10 != 0;
    let has_shader = bits & 0x20 != 0;

    // Only flush CB/DB when attachment/primitive/texture domains are requested.
    // Indirect (0x08) and shader-cache (0x20) barriers touch buffer/shader
    // domains only and must not stall color/depth render backends.
    let mut src = shaders | P::ALL_TRANSFER;
    let mut src_access = A::SHADER_STORAGE_WRITE | A::TRANSFER_WRITE;
    if has_prim || has_frag || has_tex {
        src |= P::COLOR_ATTACHMENT_OUTPUT | P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS;
        src_access |= A::COLOR_ATTACHMENT_WRITE | A::DEPTH_STENCIL_ATTACHMENT_WRITE;
    }

    let mut dst = P::empty();
    let mut dst_access = A::empty();
    if has_prim {
        dst |= shaders | P::VERTEX_ATTRIBUTE_INPUT | P::INDEX_INPUT;
        dst_access |=
            A::SHADER_READ | A::SHADER_WRITE | A::VERTEX_ATTRIBUTE_READ | A::INDEX_READ;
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
        dst_access |= A::SHADER_READ
            | A::SHADER_WRITE
            | A::UNIFORM_READ
            | A::VERTEX_ATTRIBUTE_READ;
    }
    (src, src_access, dst, dst_access)
}

impl Pending {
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
            self.external_ordered = ALL_ORDER_BITS;
            self.storage_dirty_bits = 0;
            return;
        }
        if let Some(action) = barrier.tiled_action() {
            self.work[9] += 1;
            if (2..=4).contains(&action) {
                self.work[10] += 1;
                let flushed = self.order | 0x06 | 0x10;
                let (src, src_access, dst, dst_access) = barrier_masks(flushed, &ctx.caps);
                self.order = 0;
                self.emit(ctx, cmd, rendering, src, src_access, dst, dst_access);
                self.storage_dirty_bits &= !flushed;
                self.external_ordered |= flushed;
            }
            // Enable and binning controls select a Tegra implementation mode.
            // Vulkan owns native binning; they do not observe memory contents.
            return;
        }
        let bits = barrier.guest_bits().unwrap();
        let relevant = bits & ALL_ORDER_BITS;
        self.order |= relevant;
        self.work[5] += u64::from(relevant != 0);
        // Texture descriptors are immutable and Vulkan owns depth-cache metadata.
        // Indirect (0x08), texture-invalidate (0x10), and shader-invalidate (0x20)
        // bits are honored unconditionally so cross-program and standalone barriers
        // strictly order page-table stores against subsequent shader/vertex/index/indirect reads.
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
        if !self.will_emit(op) {
            self.work[11] += 1;
            return;
        }
        self.finish(ctx, cmd, rendering);
    }

    pub fn record(&mut self, op: &Op) {
        let untracked_write = match op {
            Op::Launch(launch) => launch.shader_storage_writes(),
            // Image-only helpers, private query outputs, and tracked predicate
            // compares carry exact `Images`/`Hazards` edges without writing
            // untracked shader storage.
            Op::Clear(_)
            | Op::ColorMask(_)
            | Op::StencilMask(_)
            | Op::CopyImage(_)
            | Op::ClearTexture(_)
            | Op::InitializeImage(_)
            | Op::Compare(_)
            | Op::Timestamp(_)
            | Op::SampleReport(..)
            | Op::SampleBoundary(..)
            | Op::Barrier(_) => false,
            // Buffer transfers and opaque helpers retain conservative ordering
            // until the next scoped barrier flushes each requested domain bit.
            _ => true,
        };
        if untracked_write {
            self.storage_dirty_bits = ALL_ORDER_BITS;
        }
    }

    pub fn finish(&mut self, ctx: &Context, cmd: vk::CommandBuffer, rendering: &mut Rendering<'_>) {
        if self.order == 0 {
            return;
        }
        let bits = std::mem::take(&mut self.order);
        let (src, src_access, dst, dst_access) = barrier_masks(bits, &ctx.caps);
        self.emit(ctx, cmd, rendering, src, src_access, dst, dst_access);
        self.storage_dirty_bits &= !bits;
        self.external_ordered |= bits;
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
        self.work[7] += u64::from(rendering.active());
        rendering.end(ctx, cmd, Cut::Command(Command::Barrier));
        let memory = [vk::MemoryBarrier2::default()
            .src_stage_mask(src)
            .dst_stage_mask(dst)
            .src_access_mask(src_access)
            .dst_access_mask(dst_access)];
        unsafe {
            ctx.vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().memory_barriers(&memory),
            );
        }
    }
}
