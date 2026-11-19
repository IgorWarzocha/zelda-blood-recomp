//! Driver command state belongs to one command buffer, never to guest resources.
use super::super::{DepthState, NativeOutputState, RasterState, ShadingRateState, heap::Bound};
use crate::gpu::native_graphics::Native;
use ash::vk;
use std::sync::atomic::{AtomicU64, Ordering};

static SKIPPED_VERTEX_BINDS: AtomicU64 = AtomicU64::new(0);
static SKIPPED_INDEX_BINDS: AtomicU64 = AtomicU64::new(0);

fn skipped_bind(kind: &str, count: &AtomicU64) {
    let count = count.fetch_add(1, Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!("vk.draw_state {kind}_binds_skipped={count}");
    }
}

#[derive(Default)]
pub(in crate::gpu::game) struct DrawState {
    pipeline: Option<vk::Pipeline>,
    heap: Option<Bound>,
    raster: Option<RasterKey>,
    fragment: Option<FragmentKey>,
    viewport: Option<[u32; 6]>,
    scissor: Option<vk::Rect2D>,
    blend: Option<[u32; 4]>,
    output: Option<NativeOutputState>,
    /// Vertex bindings this command buffer already holds. A pipeline bind does
    /// not clear them; a new body and `recording_command` start from empty.
    vertices: Vec<(u32, vk::Buffer, u64)>,
    index: Option<(vk::Buffer, u64, vk::IndexType)>,
}

#[derive(PartialEq, Eq)]
struct RasterKey {
    polygon: vk::PolygonMode,
    cull: vk::CullModeFlags,
    front: vk::FrontFace,
    depth_clamp: bool,
    discard: bool,
    depth_bias: Option<[u32; 3]>,
    line_width: u32,
    provoking_last: bool,
    negative_one: bool,
    combiner: vk::FragmentShadingRateCombinerOpKHR,
}

#[derive(PartialEq, Eq)]
struct StencilKey {
    fail: vk::StencilOp,
    pass: vk::StencilOp,
    depth_fail: vk::StencilOp,
    compare: vk::CompareOp,
    compare_mask: u32,
    write_mask: u32,
    reference: u32,
}

impl From<vk::StencilOpState> for StencilKey {
    fn from(state: vk::StencilOpState) -> Self {
        Self {
            fail: state.fail_op,
            pass: state.pass_op,
            depth_fail: state.depth_fail_op,
            compare: state.compare_op,
            compare_mask: state.compare_mask,
            write_mask: state.write_mask,
            reference: state.reference,
        }
    }
}

#[derive(PartialEq, Eq)]
struct FragmentKey {
    test: bool,
    write: bool,
    compare: vk::CompareOp,
    stencil: bool,
    front: StencilKey,
    back: StencilKey,
    sample_mask: u32,
    alpha_to_coverage: bool,
    samples: vk::SampleCountFlags,
}

impl DrawState {
    pub(in crate::gpu::game) fn bind_heap(
        &mut self,
        native: &Native,
        command: vk::CommandBuffer,
        heap: &Bound,
    ) {
        if self
            .heap
            .as_ref()
            .is_some_and(|old| old.same_snapshot(heap))
        {
            return;
        }
        // This key belongs to one command buffer. Pipeline and shader/binding
        // commands invalidate it; pure transfers preserve it. Non-heap
        // descriptor commands must invalidate both heap binds and push data.
        unsafe { heap.bind(&native.heap, command) };
        self.heap = Some(heap.clone());
    }

    pub(in crate::gpu::game) fn output(
        &mut self,
        native: &Native,
        command: vk::CommandBuffer,
        state: &NativeOutputState,
    ) {
        if self.output.as_ref() != Some(state) {
            unsafe { native.output(command, state) };
            self.output = Some(*state);
        }
    }

    pub(in crate::gpu::game) fn bind_pipeline(
        &mut self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        pipeline: vk::Pipeline,
    ) {
        if self.pipeline == Some(pipeline) {
            return;
        }
        // A pipeline with static state can invalidate previously set dynamic
        // values. Vertex and index bindings are command-buffer state and stay.
        self.heap = None;
        self.raster = None;
        self.fragment = None;
        self.viewport = None;
        self.scissor = None;
        self.blend = None;
        self.output = None;
        self.pipeline = Some(pipeline);
        unsafe { device.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline) };
    }

    pub(in crate::gpu::game) fn bind_vertex(
        &mut self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        binding: u32,
        buffer: vk::Buffer,
        offset: u64,
    ) {
        let state = (binding, buffer, offset);
        if let Some(slot) = self.vertices.iter_mut().find(|slot| slot.0 == binding) {
            if *slot == state {
                skipped_bind("vertex", &SKIPPED_VERTEX_BINDS);
                return;
            }
            *slot = state;
        } else {
            self.vertices.push(state);
        }
        unsafe { device.cmd_bind_vertex_buffers(command, binding, &[buffer], &[offset]) };
    }

    pub(in crate::gpu::game) fn bind_index(
        &mut self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        buffer: vk::Buffer,
        offset: u64,
        kind: vk::IndexType,
    ) {
        if self.index == Some((buffer, offset, kind)) {
            skipped_bind("index", &SKIPPED_INDEX_BINDS);
            return;
        }
        unsafe { device.cmd_bind_index_buffer(command, buffer, offset, kind) };
        self.index = Some((buffer, offset, kind));
    }

    pub(in crate::gpu::game) fn raster(
        &mut self,
        native: &Native,
        device: &ash::Device,
        command: vk::CommandBuffer,
        raster: &RasterState,
        negative_one: bool,
        rate: &ShadingRateState,
    ) {
        let key = RasterKey {
            polygon: raster.polygon,
            cull: raster.cull,
            front: raster.front,
            depth_clamp: raster.depth_clamp,
            discard: raster.discard,
            depth_bias: raster.depth_bias.map(|bias| bias.map(f32::to_bits)),
            line_width: raster.line_width.to_bits(),
            provoking_last: raster.provoking_vertex_last,
            negative_one,
            combiner: rate.combiner,
        };
        if self.raster.as_ref() != Some(&key) {
            unsafe { native.raster(device, command, raster, negative_one, rate) };
            self.raster = Some(key);
        }
    }

    pub(in crate::gpu::game) fn fragment(
        &mut self,
        native: &Native,
        device: &ash::Device,
        command: vk::CommandBuffer,
        depth: &DepthState,
        sample_mask: u32,
        alpha_to_coverage: bool,
        samples: vk::SampleCountFlags,
    ) {
        let key = FragmentKey {
            test: depth.test,
            write: depth.write,
            compare: depth.compare,
            stencil: depth.stencil,
            front: depth.front.into(),
            back: depth.back.into(),
            sample_mask,
            alpha_to_coverage,
            samples,
        };
        if self.fragment.as_ref() != Some(&key) {
            unsafe {
                native.fragment(
                    device,
                    command,
                    depth,
                    sample_mask,
                    alpha_to_coverage,
                    samples,
                )
            };
            self.fragment = Some(key);
        }
    }

    pub(in crate::gpu::game) fn viewport(
        &mut self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        viewport: vk::Viewport,
    ) {
        let key = [
            viewport.x,
            viewport.y,
            viewport.width,
            viewport.height,
            viewport.min_depth,
            viewport.max_depth,
        ]
        .map(f32::to_bits);
        if self.viewport != Some(key) {
            unsafe { device.cmd_set_viewport(command, 0, &[viewport]) };
            self.viewport = Some(key);
        }
    }

    pub(in crate::gpu::game) fn scissor(
        &mut self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        scissor: vk::Rect2D,
    ) {
        if self.scissor != Some(scissor) {
            unsafe { device.cmd_set_scissor(command, 0, &[scissor]) };
            self.scissor = Some(scissor);
        }
    }

    pub(in crate::gpu::game) fn blend(
        &mut self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        constants: [f32; 4],
    ) {
        let key = constants.map(f32::to_bits);
        if self.blend != Some(key) {
            unsafe { device.cmd_set_blend_constants(command, &constants) };
            self.blend = Some(key);
        }
    }
}
