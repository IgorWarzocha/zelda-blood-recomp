//! Native direct Vulkan execution for Zelda.
#![deny(unsafe_op_in_unsafe_fn)]
#![recursion_limit = "256"]
mod allocation;
mod barrier {
    //! Original NVN dependency domains.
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

        pub const fn guest(bits: u32) -> Self {
            Self {
                kind: Kind::Guest,
                bits,
            }
        }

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

        pub fn global_scope(self) -> bool {
            self.kind == Kind::Global || self.unknown()
        }

        pub fn guest_bits(self) -> Option<u32> {
            (self.kind == Kind::Guest).then_some(self.bits)
        }

        pub fn tiled_action(self) -> Option<u32> {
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
mod context;
mod descriptor;
pub mod direct;
pub mod direct_heap;
mod event;
mod fault;
mod rate;
mod region;
mod stencil_clear;
pub use direct::{DirectRecorder, SamplePolicy};
pub use rate::RateBinding;
pub use region::{TextureRegion, TextureRegionUpload};
mod draw;
pub use draw::{ColorTargets, Draw, DrawArgs, RasterValues, VertexInput};
mod device;
pub mod guest_layout;
mod hazards;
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
mod output;
pub mod page_table;
pub use page_table::PageTable;
pub mod metadata {
    //! Cache accounting for owned allocations; never memory-access authority.
    use std::mem::{align_of, size_of, size_of_val};
    use std::sync::Arc;

    pub trait ScalarOwner: Send + Sync {}

    pub fn arc<T: ?Sized>(value: &Arc<T>) -> usize {
        2 * size_of::<usize>() + size_of_val(value.as_ref())
    }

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
    Sampler, SamplerOptions, SamplerViewDevice, SamplerViewRequirements, ShaderPacket,
    StorageImageBinding,
};
pub use texture_copy::ImageReplica;
mod pipeline;
mod predicate;
mod preparation;
mod publication;
pub use predicate::{Admission, Gate, PredicateLineage, PredicateOperand};
pub use preparation::Preparation;
pub use publication::DataPublication;
mod upload_arena;
pub use map::{BindingSpan, MapVacancy, MapWitness, WeakMapWitness};
pub use physical::{PhysicalReadRole, PhysicalSlice, PhysicalUse};
pub use pipeline::gpl::StageLibrary;
pub use pipeline::{
    BindingLayout, ComputeJob, FragmentOutputProfile, GraphicsIdentity, GraphicsJob,
    GraphicsPriming, GraphicsStage, Pipeline, PipelineCompiler, PrimedOutput,
};

pub struct AliasTransfer<'a> {
    pub image: &'a Surface,
    pub raw: &'a PhysicalSlice,
    pub region: &'a tiling::Region,
    pub mask: &'a [std::ops::Range<u64>],
    pub to_raw: bool,
    pub replica: Option<&'a ImageReplica>,
}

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
mod readback;
mod samples;
pub use samples::Samples;
mod renderer;
mod resource_read;
pub mod scene;
pub use readback::{PublishedReadback, Readback};
pub use resource_read::ReadResource;
mod surface;
mod texture;
mod timeline;
mod timestamp;
pub use ash::vk as abi;
pub use surface::{ColourFormat, Surface, WeakSurface};
pub use texture::{TextureInfo, TextureUpload, TextureView, TextureViewInfo};

pub use allocation::{CpuPool, GuestRegistration, Pool};
pub use device::Device;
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
