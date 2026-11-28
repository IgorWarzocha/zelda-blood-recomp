//! Native lists for Zelda. Compilation owns address resolution and Vulkan encoding.
#![deny(unsafe_op_in_unsafe_fn)]
// Weak view/pipeline nominations deepen the existing Context/material/slot
// Send/Sync proof. Allow rustc to close that graph without changing ownership.
#![recursion_limit = "256"]
mod allocation;
mod barrier;
pub use barrier::Barrier;
mod astc;
pub mod tiling;
pub use native_vk::graphics::GpuCaps;
mod clear;
mod color_clear;
mod command_capacity;
pub use command_capacity::CommandCapacity;
mod commands;
mod context;
mod descriptor;
mod event;
mod execute;
pub use execute::LaunchPlan;
mod fault;
mod generated;
mod rate;
mod region;
mod stencil_clear;
pub use rate::RateBinding;
pub use region::{TextureRegion, TextureRegionUpload};
mod draw;
pub use draw::{ColorTargets, Draw, DrawArgs, RasterValues, VertexInput};
mod device;
mod footprint;
mod image_footprint;
pub use image_footprint::{TextureAccess, TextureAccessRef};
pub mod guest_layout;
mod hazards;
mod host_observation;
pub use host_observation::HostObservation;
mod kernel;
mod map;
mod null_slot;
mod output;
pub use null_slot::NullCheck;
pub mod metadata;
mod physical;
mod texture_copy;
pub use descriptor::{
    Descriptor, DescriptorLayout, DescriptorMaterial, DescriptorValue, MaterialBinding,
    SampledArray, SampledArrayOwner, SampledBinding, SampledGroup, SampledImage, SampledPage,
    SampledRow, SampledRows, Sampler, SamplerArray, SamplerGroup, SamplerOptions,
    SamplerViewDevice, SamplerViewRequirements, ShaderPacket, TextureInput, TextureInputOrigin,
    TextureQualifier, binding_product_totals,
};
pub use texture_copy::ImageReplica;
mod pipeline;
mod predicate;
mod preparation;
mod publication;
pub use predicate::{PredicateCompare, PredicateDraw, PredicateOperand, PredicateVerdict};
pub use preparation::{BindingCoverage, Preparation, Sealing};
pub use publication::{DataPublication, DormantInputs, DormantReceipt, ImmutableRoot, SparseData};
mod upload_arena;
pub use map::{BindingSpan, MapVacancy, MapWitness};
pub use physical::{
    AllocationWitness, PhysicalInputs, PhysicalReadRole, PhysicalSlice, PhysicalUse, ShaderInputs,
};
pub use pipeline::{
    BindingLayout, ComputeJob, GraphicsIdentity, GraphicsJob, GraphicsStage, Pipeline,
    PipelineCompiler,
};
pub mod graphics {
    pub use native_vk::graphics::{
        ColorState, DepthState, DeviceShaderStage, GraphicsRecipe, RasterState, ShadingRateState,
        rate_palette,
    };
}
mod program;
mod progress;
pub use progress::ProgressWait;
mod readback;
mod retirement;
mod samples;
pub use samples::Samples;
mod renderer;
mod resource_read;
mod resource_use;
pub use resource_use::{ImageStorage, ResourceMatch, ResourceQuery};
pub mod scene;
pub(crate) use footprint::BufferAccess;
pub use footprint::{InputRead, InputRole, input_authority_diagnostics};
pub use readback::{
    DispatchCapture, DispatchTarget, PublishedReadback, Readback, argument_probe_active,
    argument_probe_enabled, dispatch_capture_active,
};
pub use resource_read::ReadResource;
mod surface;
mod texture;
mod timeline;
mod timestamp;
pub use ash::vk as abi;
pub use surface::{ColourFormat, Surface, WeakSurface};
pub use texture::{
    TextureEffectRows, TextureEffects, TextureInfo, TextureUpload, TextureView, TextureViewInfo,
};

pub use allocation::{CpuPool, GuestRegistration, Pool};
pub use commands::{Recorder, Recording};
pub use device::Device;
pub use program::{
    AccessPoint, AliasTransfer, BatchRecording, CpuAccess, CpuInputs, CpuRange, LaunchMaterials,
    LinkedBatch, OrderedBatch, PhysicalAccess, PhysicalAccesses, PredicateMetadata,
    PredicatePreparation, PredicateSource, PreparedMetadata, Program, RawProducer, RecordingPool,
};
pub use timeline::Submission;
pub use upload_arena::{UploadMiss, UploadWitness};

use ash::vk;
#[derive(Clone, Debug)]
pub enum Error {
    ShaderFault([u32; 8]),
    AttributedShaderFault { source: [u8; 32], words: [u32; 8] },
    Loader(String),
    DriverAdmission(String),
    Resource(String),
    NoDevice(&'static str),
    Vulkan(vk::Result),
    Address(u64),
    DiscontiguousBinding,
    Invalid(&'static str),
    StaleMapping,
    WrongDevice,
}
impl From<vk::Result> for Error {
    fn from(result: vk::Result) -> Self {
        Self::Vulkan(result)
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
