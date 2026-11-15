//! Exact in-memory PSO identity. The owning Executor fixes the logical device.
use super::{g, n, v};
use std::sync::Arc;
mod anticipated;
mod cache;
mod required;
mod variants;
pub(in crate::native::replay) use cache::Pipelines;
pub(in crate::native::replay) use variants::Job as VariantJob;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(in crate::native::replay) struct Stage {
    pub fingerprint: [u8; 32],
    pub abi: u32,
    pub stage: u8,
}

impl Stage {
    pub fn new(artifact: &n::Artifact) -> Self {
        Self {
            fingerprint: artifact.fingerprint,
            abi: artifact.abi_version,
            stage: artifact.stage.native_index() as u8,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(in crate::native::replay) struct Device {
    pub descriptor_heap: bool,
    pub dynamic_fixed: bool,
    pub dynamic_output: bool,
    pub provoking_last: bool,
    pub subgroup32: u32,
    pub root_bytes: u32,
}

impl Device {
    pub fn new(caps: vk::NativeCapabilities, dynamic_fixed: bool, provoking_last: bool) -> Self {
        Self {
            descriptor_heap: caps.descriptor_heap,
            dynamic_fixed,
            dynamic_output: false,
            provoking_last,
            subgroup32: caps.subgroup32_stages.as_raw(),
            root_bytes: vk::NATIVE_ROOT_BYTES,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(in crate::native::replay) struct Options {
    pub subgroup32: u32,
    pub patch_points: u32,
    pub samples: u32,
    pub specialization: Arc<[vk::NativeStageSpecialization]>,
}

impl From<&vk::NativePipelineOptions> for Options {
    fn from(options: &vk::NativePipelineOptions) -> Self {
        Self {
            subgroup32: options.subgroup32.as_raw(),
            patch_points: options.patch_control_points,
            samples: options.rasterization_samples,
            specialization: options.specialization.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(in crate::native::replay) struct Common {
    pub blend: [u64; 8],
    pub color: u32,
    pub channel_mask: u32,
    pub restart: bool,
    pub patch_size: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(in crate::native::replay) struct Fixed {
    pub common: Common,
    pub polygon: u32,
    pub depth: u64,
    pub sample_mask: u32,
    pub alpha_to_coverage: bool,
    pub line_width: u32,
    pub stencil: [[u32; 3]; 2],
    pub depth_clamp: bool,
    pub discard: bool,
    pub polygon_offset: [u32; 3],
    pub blend_color: [u32; 4],
    pub negative_one_to_one: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(in crate::native::replay) enum Baked {
    Dynamic(Common),
    Fixed(Fixed),
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(in crate::native::replay) struct Graphics {
    pub device: Device,
    pub options: Options,
    pub stages: Arc<[Stage]>,
    pub declarations: Arc<[g::DescriptorBinding]>,
    pub primitive: i32,
    pub formats: Vec<i32>,
    pub depth: i32,
    pub stencil: i32,
    pub bindings: Vec<[u32; 3]>,
    pub attributes: Vec<[u32; 4]>,
    pub masks: [u32; 8],
    pub rates: [u32; 16],
    pub combiner: i32,
    pub mesh: bool,
    pub baked: Baked,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(in crate::native::replay) enum Key {
    Compute {
        stage: Stage,
        declarations: Arc<[g::DescriptorBinding]>,
        device: Device,
        options: Options,
    },
    Graphics(Box<Graphics>),
}

impl Key {
    pub(in crate::native::replay) fn with_specialization(
        mut self,
        value: Arc<[vk::NativeStageSpecialization]>,
    ) -> Self {
        match &mut self {
            Self::Compute { options, .. } => options.specialization = value,
            Self::Graphics(key) => key.options.specialization = value,
        }
        self
    }
}

pub(in crate::native::replay) fn compute_options(
    caps: vk::NativeCapabilities,
) -> vk::NativePipelineOptions {
    vk::NativePipelineOptions {
        subgroup32: caps.subgroup32_stages & v::ShaderStageFlags::COMPUTE,
        ..Default::default()
    }
}

pub(in crate::native::replay) fn compute_key(
    artifact: &n::Artifact,
    declarations: Arc<[g::DescriptorBinding]>,
    caps: vk::NativeCapabilities,
) -> Key {
    Key::Compute {
        stage: Stage::new(artifact),
        declarations,
        device: Device::new(caps, false, false),
        options: (&compute_options(caps)).into(),
    }
}
