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

#[derive(Default)]
pub(super) struct Pending {
    order: u32,
    external_ordered: u32,
    storage_writes: bool,
    pub work: [u64; 12],
}

fn destinations(bits: u32) -> P {
    let mut stages = P::empty();
    if bits & 1 != 0 {
        stages |= P::ALL_GRAPHICS | P::COMPUTE_SHADER;
    }
    if bits & 6 != 0 {
        stages |= P::FRAGMENT_SHADER
            | P::EARLY_FRAGMENT_TESTS
            | P::LATE_FRAGMENT_TESTS
            | P::COLOR_ATTACHMENT_OUTPUT;
    }
    if bits & (0x08 | 0x20) != 0 {
        stages |= P::DRAW_INDIRECT | P::ALL_GRAPHICS | P::COMPUTE_SHADER;
    }
    stages
}

impl Pending {
    pub fn has_order(&self) -> bool {
        self.order != 0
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
            self.emit(ctx, cmd, rendering, P::ALL_COMMANDS, P::ALL_COMMANDS);
            // Only this full read/write dependency publishes every tracked
            // destination domain. A scoped barrier must not erase hazards.
            seen.clear();
            self.external_ordered = 7;
            self.storage_writes = false;
            return;
        }
        if let Some(action) = barrier.tiled_action() {
            self.work[9] += 1;
            if (2..=4).contains(&action) {
                self.work[10] += 1;
                let dst = destinations(self.order)
                    | P::ALL_GRAPHICS
                    | P::COMPUTE_SHADER
                    | P::ALL_TRANSFER;
                self.order = 0;
                self.emit(
                    ctx,
                    cmd,
                    rendering,
                    P::ALL_GRAPHICS | P::COMPUTE_SHADER | P::ALL_TRANSFER,
                    dst,
                );
            }
            // Enable and binning controls select a Tegra implementation mode.
            // Vulkan owns native binning; they do not observe memory contents.
            return;
        }
        let bits = barrier.guest_bits().unwrap();
        let mask = if self.storage_writes {
            7 | 0x08 | 0x20
        } else {
            7
        };
        let relevant = bits & mask;
        self.order |= relevant;
        self.work[5] += u64::from(relevant != 0);
        // Texture descriptors are immutable and Vulkan owns depth-cache metadata.
        // Indirect (0x08) and shader-invalidate (0x20) bits are honored whenever
        // prior shader/bindless storage writes occurred so page-table writers are
        // strictly ordered against subsequent shader/vertex/index/indirect reads.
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
        // Attachment-only draws are raster ordered within one rendering
        // instance. Retained hazards still acquire any actual sampled feedback
        // or overlapping buffer writer. A later storage writer must also wait
        // for the earlier readers, even if no earlier shader wrote memory.
        if readonly_draw && !self.storage_writes && self.order & !self.external_ordered == 0 {
            self.work[11] += 1;
            return;
        }
        self.finish(ctx, cmd, rendering);
    }

    pub fn record(&mut self, op: &Op) {
        self.storage_writes |= match op {
            Op::Launch(launch) => launch.shader_storage_writes(),
            // Private query outputs keep their original exact write hazards.
            // Their implementation kernels are not guest storage writers.
            Op::Timestamp(_) | Op::SampleReport(..) | Op::SampleBoundary(..) | Op::Barrier(_) => {
                false
            }
            // Opaque helper/global effects retain the conservative ordering path.
            _ => true,
        };
    }

    pub fn finish(&mut self, ctx: &Context, cmd: vk::CommandBuffer, rendering: &mut Rendering<'_>) {
        if self.order == 0 {
            return;
        }
        let bits = std::mem::take(&mut self.order);
        self.emit(
            ctx,
            cmd,
            rendering,
            P::ALL_GRAPHICS | P::COMPUTE_SHADER | P::ALL_TRANSFER,
            destinations(bits),
        );
        self.external_ordered |= bits;
    }

    fn emit(
        &mut self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        rendering: &mut Rendering<'_>,
        src: P,
        dst: P,
    ) {
        self.work[6] += 1;
        self.work[7] += u64::from(rendering.active());
        rendering.end(ctx, cmd, Cut::Command(Command::Barrier));
        let memory = [vk::MemoryBarrier2::default()
            .src_stage_mask(src)
            .dst_stage_mask(dst)
            .src_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)
            .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)];
        unsafe {
            ctx.vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().memory_barriers(&memory),
            );
        }
    }
}
