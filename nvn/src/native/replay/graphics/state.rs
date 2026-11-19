use crate::record::*;

/// Binding-owned command product. These are logical view/serial declarations,
/// never resident image handles or permission to skip a write dependency.
#[derive(Debug)]
pub(in crate::native::replay) struct TargetSet {
    set: SetRenderTargets,
    pub active: Box<[AttachedTexture]>,
    pub writes: Box<[AttachedTexture]>,
    pub samples: std::sync::OnceLock<u32>,
}
impl TargetSet {
    pub(super) fn new(set: SetRenderTargets) -> Self {
        let active: Box<[_]> = set
            .color
            .iter()
            .take(set.count as usize)
            .chain([&set.depth])
            .flatten()
            .copied()
            .collect();
        let writes = active
            .iter()
            .copied()
            .map(super::super::textures::attachment_write)
            .collect();
        Self {
            set,
            active,
            writes,
            samples: Default::default(),
        }
    }
}
impl std::ops::Deref for TargetSet {
    type Target = SetRenderTargets;
    fn deref(&self) -> &Self::Target {
        &self.set
    }
}

#[derive(Clone, Debug)]
pub(in crate::native::replay) struct Snapshot {
    pub(in crate::native::replay::graphics) shading_rate: super::shading_rate::State,
    pub sample_mask: u32,
    pub alpha_to_coverage: bool,
    pub programs: [Option<u64>; 8],
    pub targets: Option<std::sync::Arc<TargetSet>>,
    pub blend: [u64; 8],
    pub color: u32,
    pub channel_mask: u32,
    pub polygon: u32,
    pub depth: u64,
    pub attributes: [u32; 16],
    pub streams: [VertexStream; 16],
    pub vertices: [BufferRange; 16],
    pub viewport: Option<Viewport>,
    pub scissor: Option<Scissor>,
    pub depth_range: [f32; 2],
    pub stencil: [[u32; 3]; 2],
    pub polygon_offset: [f32; 3],
    pub blend_color: [f32; 4],
    pub depth_clamp: bool,
    pub discard: bool,
    pub render: bool,
    pub condition: Option<RenderCondition>,
    pub restart: Option<u32>,
    pub point_size: f32,
    pub line_width: f32,
    pub alpha_ref: f32,
    pub geometry_mode: i32,
    pub patch_size: u32,
}
impl Default for Snapshot {
    fn default() -> Self {
        // NVN defaults, also recorded by vk_pipeline.c::vk_pipe_state_defaults.
        Self {
            shading_rate: Default::default(),
            sample_mask: u32::MAX,
            alpha_to_coverage: false,
            programs: [None; 8],
            targets: None,
            blend: std::array::from_fn(|i| {
                i as u64 | 2 << 3 | 1 << 10 | 2 << 17 | 1 << 24 | 1 << 31 | 1 << 34
            }),
            color: 3 << 8 | 8 << 12,
            channel_mask: u32::MAX,
            polygon: 1 << 2 | 2 << 3,
            depth: 2
                | 2 << 2
                | 8 << 7
                | 8 << 11
                | 1 << 15
                | 1 << 19
                | 1 << 23
                | 1 << 27
                | 1 << 31
                | 1 << 35,
            attributes: [0; 16],
            streams: [VertexStream {
                stride: 0,
                divisor: 0,
            }; 16],
            vertices: [BufferRange {
                address: GuestAddr::new(0),
                size: 0,
            }; 16],
            viewport: None,
            scissor: None,
            depth_range: [0., 1.],
            stencil: [[u32::MAX, u32::MAX, 0]; 2],
            polygon_offset: [0.; 3],
            blend_color: [0.; 4],
            depth_clamp: false,
            discard: false,
            render: true,
            condition: None,
            restart: None,
            point_size: 1.,
            line_width: 1.,
            alpha_ref: 0.,
            geometry_mode: 0,
            patch_size: 3,
        }
    }
}
