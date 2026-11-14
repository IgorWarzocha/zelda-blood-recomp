/// Recoverable replay, record, and completion failures.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// Guest work cannot be represented by the connected renderer yet.
    Unsupported,
    /// Linear RGBA capture only accepts explicit eight-bit RGBA/BGRA formats.
    ReadbackFormat { format: i32 },
    /// The backend has shut down.
    ShutDown,
    /// A recorder or queue call does not match its phase.
    Phase,
    /// A submission still contains `Call` or `Jump`. Event splits need a flat copy.
    NotFlat,
    /// A queue wait is not an earlier guest ticket.
    Dependency,
    /// A second present would overlap more than one frame, and replay is not stalled.
    FrameBound,
    /// Queued uniform bytes would pass the one-frame budget, and replay is not stalled.
    UniformBudget,
    /// The recorder ring cannot take another packet until it drains.
    RingFull,
    /// One packet is larger than a quarter of the ring.
    PacketTooLarge,
    /// Shutdown cannot drain a queue that is still stopped.
    Blocked,
    /// The scheduler selected work and then made no progress.
    Spin,
    /// A sample named an image this backend has not created.
    Missing,
    /// A discrete RADV device is unavailable or already faulted.
    Device,
    /// Vulkan reported device loss; outstanding GPU writes are not publishable.
    DeviceLost,
    /// A reported device fault, including driver-masked recovery/reset.
    DeviceFault { flags: u32 },
    /// Linux AMDGPU reports a reset or lost VRAM since this device was opened.
    DeviceReset { flags: u64 },
    /// Device memory could not be allocated.
    Memory,
    /// Transient descriptor allocation failed with this original Vulkan result.
    DescriptorAllocation {
        operation: &'static str,
        result: i32,
    },
    /// A shader module could not be created.
    Shader,
    /// A pipeline could not be created.
    Pipeline,
    /// Optional cache-only creation needs compiler work; no executable was installed.
    PipelineCompileRequired,
    /// Preserve the driver's exact creation failure for optional admission.
    PipelineCreate { result: i32 },
    /// A driver-worker panic is not a rejected optimization.
    CompilerPanic,
    /// Queue submission failed.
    Submit,
    /// A hardware fence wait failed.
    Fence,
    /// A presentable surface or swapchain is missing.
    Surface,
    /// A presentation operation failed; preserve its exact Vulkan result.
    Present { stage: &'static str, result: i32 },
}

impl Error {
    pub(crate) fn optional_pipeline_rejection(self) -> bool {
        use ash::vk;
        match self {
            Self::PipelineCompileRequired | Self::Pipeline | Self::Shader | Self::Unsupported => {
                true
            }
            Self::PipelineCreate { result } => matches!(
                vk::Result::from_raw(result),
                vk::Result::ERROR_OUT_OF_HOST_MEMORY
                    | vk::Result::ERROR_OUT_OF_DEVICE_MEMORY
                    | vk::Result::ERROR_INVALID_SHADER_NV
                    | vk::Result::PIPELINE_COMPILE_REQUIRED
                    | vk::Result::ERROR_INVALID_OPAQUE_CAPTURE_ADDRESS
            ),
            _ => false,
        }
    }
}
