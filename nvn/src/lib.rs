//! Native lists for Zelda. Compilation owns address resolution and Vulkan encoding.
#![deny(unsafe_op_in_unsafe_fn)]
// Weak view/pipeline nominations deepen the existing Context/material/slot
// Send/Sync proof. Allow rustc to close that graph without changing ownership.
#![recursion_limit = "256"]
mod allocation;
mod barrier {
    //! Original NVN dependency domains. Immutable descriptor and depth-cache state
    //! belongs to native resource owners; it is not a queue-wide memory dependency.
    use crate::Error;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct Barrier {
        kind: Kind,
        bits: u32,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum Kind {
        Global,
        Guest,
        TiledCache,
    }

    impl Barrier {
        pub const fn global() -> Self {
            Self {
                kind: Kind::Global,
                bits: 0,
            }
        }

        /// NVNbarrierBits: primitive, fragment, tiled-fragment, indirect, texture,
        /// shader, texture-descriptor and ZCull domains occupy bits 0 through 7.
        pub const fn guest(bits: u32) -> Self {
            Self {
                kind: Kind::Guest,
                bits,
            }
        }

        /// The original action remains distinct from a guest memory barrier.
        pub fn tiled_cache(action: u32) -> Result<Self, Error> {
            if !(1..=6).contains(&action) {
                return Err(Error::Invalid("invalid NVN tiled-cache action"));
            }
            Ok(Self {
                kind: Kind::TiledCache,
                bits: action,
            })
        }

        pub(crate) fn unknown(self) -> bool {
            self.kind == Kind::Guest && self.bits & !0xff != 0
        }

        pub(crate) fn global_scope(self) -> bool {
            self.kind == Kind::Global || self.unknown()
        }

        pub(crate) fn guest_bits(self) -> Option<u32> {
            (self.kind == Kind::Guest).then_some(self.bits)
        }

        pub(crate) fn tiled_action(self) -> Option<u32> {
            (self.kind == Kind::TiledCache).then_some(self.bits)
        }
    }
}
pub use barrier::Barrier;
mod astc;
pub mod tiling;
pub use native_vk::graphics::GpuCaps;
mod clear;
mod color_clear;
mod command_capacity {
    //! Host transport bounds. None is a guest-visible allocation limit.
    #[derive(Debug)]
    pub struct CommandCapacity {
        pub launch_window: usize,
        pub entry_window: usize,
        pub source_operations: usize,
        pub ready_programs: usize,
        pub ready_prefixes: usize,
        pub(crate) group_fragments: usize,
        pub(crate) group_operations: usize,
        pub(crate) ordered_recordings: usize,
        pub(crate) publication_charge: u64,
    }

    impl CommandCapacity {
        pub const fn current() -> &'static Self {
            &Self {
                launch_window: 256,
                entry_window: 1024,
                source_operations: 1024,
                ready_programs: 1024,
                ready_prefixes: 2048,
                group_fragments: 16,
                group_operations: 256,
                ordered_recordings: 16,
                publication_charge: 512 << 20,
            }
        }
    }
}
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
mod kernel {
    use crate::{Error, context::Context};
    use ash::vk;
    use native_vk::graphics::DeviceShaderStage;
    use std::sync::Arc;
    pub(crate) struct Kernel {
        pub(crate) ctx: Arc<Context>,
        pub(crate) layout: vk::PipelineLayout,
        pub(crate) handle: vk::Pipeline,
    }

    impl Kernel {
        pub(crate) fn new(
            ctx: &Arc<Context>,
            spirv: &[u8],
            size: u32,
            source: &'static str,
        ) -> Result<Self, Error> {
            Self::with_sets(ctx, spirv, size, source, &[])
        }

        pub(crate) fn with_sets(
            ctx: &Arc<Context>,
            spirv: &[u8],
            size: u32,
            source: &'static str,
            sets: &[vk::DescriptorSetLayout],
        ) -> Result<Self, Error> {
            let mut p = Kernel {
                ctx: ctx.clone(),
                layout: vk::PipelineLayout::null(),
                handle: vk::Pipeline::null(),
            };
            let d = &ctx.vk;
            let push = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
                .size(size)];
            unsafe {
                p.layout = d.create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(sets)
                        .push_constant_ranges(&push),
                    None,
                )?;
            }
            let words = ash::util::read_spv(&mut std::io::Cursor::new(spirv))
                .map_err(|_| Error::Invalid("invalid native utility shader"))?;
            p.handle = unsafe {
                ctx.renderer.create_compute_pipeline(
                    p.layout,
                    &DeviceShaderStage {
                        stage: vk::ShaderStageFlags::COMPUTE,
                        spirv: &words,
                        specialization: &[],
                        subgroup32: false,
                        full_subgroups: false,
                    },
                    source,
                )
            }?;
            Ok(p)
        }
    }
    impl Drop for Kernel {
        fn drop(&mut self) {
            let d = &self.ctx.vk;
            unsafe {
                d.destroy_pipeline(self.handle, None);
                d.destroy_pipeline_layout(self.layout, None);
            }
        }
    }
}
mod map;
mod null_slot;
mod output;
pub mod page_table;
pub use null_slot::NullCheck;
pub use page_table::PageTable;
pub mod metadata {
    //! Cache accounting for owned allocations; never memory-access authority.
    use std::mem::{align_of, size_of, size_of_val};
    use std::sync::Arc;

    /// Resource-free scalar inputs retained by an immutable native product.
    /// Implementations own no guest target, descriptor authority or completion.
    /// They may retain immutable native metadata backing independently of targets.
    pub trait ScalarOwner: Send + Sync {}

    pub fn arc<T: ?Sized>(value: &Arc<T>) -> usize {
        2 * size_of::<usize>() + size_of_val(value.as_ref())
    }

    /// Conservative allocation bound for the standard library's 11-slot BTree
    /// nodes (B=6, minimum five keys outside the root). Charge every possible node
    /// as internal, including spare slots and edge pointers. Recheck this accounting
    /// if Rust changes that layout; no runtime validity depends on this estimate.
    /// Source: https://doc.rust-lang.org/src/alloc/collections/btree/node.rs.html
    pub fn tree<K, V>(len: usize) -> usize {
        if len == 0 {
            return 0;
        }
        let node = 16
            + 12 * size_of::<usize>()
            + align_of::<K>()
            + align_of::<V>()
            + 11 * (size_of::<K>() + size_of::<V>());
        (len / 5 + 1).saturating_mul(node)
    }
}
mod physical;
mod texture_copy;
pub use descriptor::{
    Descriptor, DescriptorLayout, DescriptorMaterial, DescriptorValue, MaterialBinding,
    SampledArray, SampledArrayOwner, SampledBinding, SampledGroup, SampledImage, SampledPage,
    SampledRow, SampledRows, Sampler, SamplerArray, SamplerGroup, SamplerOptions,
    SamplerViewDevice, SamplerViewRequirements, ShaderPacket, TextureInput, TextureInputOrigin,
    TextureQualifier, TextureWordReader,
};
pub use texture_copy::ImageReplica;
mod pipeline;
mod predicate;
mod preparation;
mod publication;
pub use predicate::{OpPredicate, PredicateDraw, PredicateLineage, PredicateOperand};
pub use preparation::{BindingCoverage, Preparation, Sealing};
pub use publication::{DataPublication, DormantInputs, DormantReceipt, ImmutableRoot, SparseData};
mod upload_arena;
pub use map::{BindingSpan, MapVacancy, MapWitness, WeakMapWitness};
pub use physical::{
    AllocationWitness, PhysicalInputs, PhysicalReadRole, PhysicalSlice, PhysicalUse, ShaderInputs,
};
pub use pipeline::gpl::StageLibrary;
pub use pipeline::{
    BindingLayout, ComputeJob, FragmentOutputProfile, GraphicsIdentity, GraphicsJob,
    GraphicsPriming, GraphicsStage, Pipeline, PipelineCompiler, PrimedOutput,
};

/// One shared per-vertex binding projected to the locations consumed by a VS.
/// Index type is needed by the scratch invocation, not part of the link key.
pub struct IndexedOutput<'a> {
    pub binding: ash::vk::VertexInputBindingDescription,
    pub attributes: &'a [ash::vk::VertexInputAttributeDescription],
    pub index_type: ash::vk::IndexType,
}

pub mod graphics {
    pub use native_vk::graphics::{
        ColorState, DepthState, DeviceShaderStage, DynamicState3Caps, GraphicsRecipe, RasterState,
        ShadingRateState, rate_palette,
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
pub use readback::{PublishedReadback, Readback};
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
    AccessPoint, AliasTransfer, BatchRecording, CpuInputs, CpuRange, LaunchMaterials, LinkedBatch,
    OrderedBatch, PhysicalAccess, PhysicalAccesses, PredicateMetadata, PredicatePreparation,
    PredicateSource, PreparedMetadata, Program, RawProducer, RecordingPool,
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
