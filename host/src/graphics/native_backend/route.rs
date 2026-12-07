//! Each generated native callback has one SDK owner and compile-time dispatch metadata.
use super::{cpu_inputs, guest_commands, guest_memory, mutation};

#[derive(Clone, Copy)]
pub(crate) enum Owner {
    Device,
    DeviceObject,
    Command,
    Recorder,
    NativeRecorder,
    StateObject,
    Resource,
    ResourceAbi,
    BufferObject,
    TextureObject,
    DescriptorPool,
    Shader,
    Sampler,
    Window,
    Unsupported,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpecialProc {
    None,
    QueueSubmitCommands,
    QueuePresentTexture,
    MappedRange,
    FastEvent,
    TextureInitialize,
    DeviceFinalizeCommandHandle,
    CommandBufferInitialize,
    ClearColor,
    CallOrCopyCommands,
}

#[derive(Clone, Copy)]
pub(crate) struct ProcMeta {
    pub name: &'static str,
    pub owner: Owner,
    pub mutation_required: bool,
    pub sdk_input: cpu_inputs::SdkInput,
    pub recorder_input: cpu_inputs::RecorderInput,
    pub special: SpecialProc,
    pub abi_op: guest_memory::ResourceAbiOp,
    pub buffer_op: Option<guest_memory::BufferOp>,
    pub state_op: Option<guest_commands::StateObjectOp>,
    pub local_op: guest_commands::LocalOp,
    pub recorder_resources: bool,
    pub recorder_event: bool,
    pub recorder_texture: bool,
    pub recorder_transfer: bool,
    pub scalar: Option<guest_commands::ScalarOperation>,
}

pub(crate) const fn proc_meta(name: &'static str) -> ProcMeta {
    let owner = owner(name);
    let special = match name.as_bytes() {
        b"nvnQueueSubmitCommands" => SpecialProc::QueueSubmitCommands,
        b"nvnQueuePresentTexture" => SpecialProc::QueuePresentTexture,
        b"nvnMemoryPoolFlushMappedRange"
        | b"nvnMemoryPoolInvalidateMappedRange"
        | b"nvnBufferFlushMappedRange"
        | b"nvnBufferInvalidateMappedRange" => SpecialProc::MappedRange,
        b"nvnEventBuilderSetDefaults"
        | b"nvnEventBuilderSetStorage"
        | b"nvnEventBuilderGetMemoryPool"
        | b"nvnEventBuilderGetMemoryOffset"
        | b"nvnEventBuilderGetStorage"
        | b"nvnEventGetMemoryPool"
        | b"nvnEventGetMemoryOffset"
        | b"nvnEventGetValue"
        | b"nvnEventSignal" => SpecialProc::FastEvent,
        b"nvnTextureInitialize" => SpecialProc::TextureInitialize,
        b"nvnDeviceFinalizeCommandHandle" => SpecialProc::DeviceFinalizeCommandHandle,
        b"nvnCommandBufferInitialize" => SpecialProc::CommandBufferInitialize,
        b"nvnCommandBufferClearColor"
        | b"nvnCommandBufferClearColori"
        | b"nvnCommandBufferClearColorui" => SpecialProc::ClearColor,
        b"nvnCommandBufferCallCommands" | b"nvnCommandBufferCopyCommands" => {
            SpecialProc::CallOrCopyCommands
        }
        _ => SpecialProc::None,
    };
    ProcMeta {
        name,
        owner,
        mutation_required: mutation::required(owner, name),
        sdk_input: cpu_inputs::classify_sdk(owner, name),
        recorder_input: match owner {
            Owner::Recorder | Owner::NativeRecorder => cpu_inputs::classify_recorder(name),
            _ => cpu_inputs::RecorderInput::None,
        },
        special,
        abi_op: match owner {
            Owner::ResourceAbi => guest_memory::classify_abi(name),
            _ => guest_memory::ResourceAbiOp::Unknown,
        },
        buffer_op: match owner {
            Owner::BufferObject => guest_memory::BufferOp::named(name),
            _ => None,
        },
        state_op: match owner {
            Owner::StateObject => guest_commands::StateObjectOp::named(name),
            _ => None,
        },
        local_op: match owner {
            Owner::Recorder => guest_commands::LocalOp::named(name),
            _ => guest_commands::LocalOp::Other,
        },
        recorder_resources: guest_commands::RecorderResources::owns(name),
        recorder_event: guest_commands::RecorderEvent::owns(name),
        recorder_texture: guest_commands::RecorderOwner::owns_texture(name),
        recorder_transfer: guest_commands::RecorderOwner::owns_transfer(name),
        scalar: guest_commands::ScalarOperation::named(name),
    }
}

pub(crate) const fn owner(name: &str) -> Owner {
    let name = name.as_bytes();
    match name {
        b"nvnQueuePresentTexture" => return Owner::Window,
        b"nvnBufferInitialize"
        | b"nvnBufferFinalize"
        | b"nvnBufferGetAddress"
        | b"nvnBufferMap"
        | b"nvnBufferGetSize"
        | b"nvnBufferGetMemoryPool"
        | b"nvnBufferGetMemoryOffset"
        | b"nvnBufferGetDebugID"
        | b"nvnBufferSetDebugLabel" => return Owner::BufferObject,
        b"nvnTextureFinalize" | b"nvnTextureSetDebugLabel" | b"nvnTextureCompare" => {
            return Owner::TextureObject;
        }
        b"nvnMemoryPoolGetSize" | b"nvnMemoryPoolGetBufferAddress" | b"nvnMemoryPoolGetFlags" => {
            return Owner::ResourceAbi;
        }
        // Launch decoding retains original operands in the recorder. Native
        // resource admission and execution belong to the later queue consumer.
        b"nvnCommandBufferClearColor"
        | b"nvnCommandBufferClearColori"
        | b"nvnCommandBufferClearColorui"
        | b"nvnCommandBufferClearDepthStencil"
        | b"nvnCommandBufferDispatchCompute"
        | b"nvnCommandBufferDispatchComputeIndirect"
        | b"nvnCommandBufferDrawArrays"
        | b"nvnCommandBufferDrawArraysInstanced"
        | b"nvnCommandBufferDrawElements"
        | b"nvnCommandBufferDrawElementsBaseVertex"
        | b"nvnCommandBufferDrawElementsInstanced"
        | b"nvnCommandBufferDrawArraysIndirect"
        | b"nvnCommandBufferDrawElementsIndirect"
        | b"nvnCommandBufferDrawMeshTasks"
        | b"nvnCommandBufferDrawMeshTasks3D"
        | b"nvnCommandBufferDrawMeshTasksIndirect"
        | b"nvnCommandBufferDrawMeshTasks3DIndirect" => return Owner::Recorder,
        b"nvnDeviceFinalizeCommandHandle"
        | b"nvnCommandBufferShadingRateImagePalette"
        | b"nvnCommandBufferBarrier"
        | b"nvnCommandBufferBeginRecording"
        | b"nvnCommandBufferEndRecording"
        | b"nvnCommandBufferCallCommands"
        | b"nvnCommandBufferCopyCommands"
        | b"nvnCommandBufferAddCommandMemory"
        | b"nvnCommandBufferAddControlMemory"
        | b"nvnCommandBufferFinalize"
        | b"nvnCommandBufferIsRecording" => return Owner::Recorder,
        b"nvnCommandBufferBindProgram"
        | b"nvnCommandBufferSetTexturePool"
        | b"nvnCommandBufferSetSamplerPool"
        | b"nvnCommandBufferSetRecordingMode"
        | b"nvnCommandBufferSetShaderScratchMemory"
        | b"nvnCommandBufferSetComputeOverlapMode"
        | b"nvnCommandBufferSetComputeWorkloadPriority"
        | b"nvnCommandBufferSetConservativeRasterEnable"
        | b"nvnCommandBufferSetConservativeRasterDilate"
        | b"nvnCommandBufferResetCounter"
        | b"nvnCommandBufferReportCounter" => return Owner::Recorder,
        b"nvnCommandBufferBindShadingRateImage" | b"nvnCommandBufferSetRenderTargets" => {
            return Owner::NativeRecorder;
        }
        b"nvnDeviceInitialize"
        | b"nvnDeviceFinalize"
        | b"nvnDeviceGetFlags"
        | b"nvnDeviceGetWindowOriginMode"
        | b"nvnDeviceGetDepthMode"
        | b"nvnDeviceSetWindowOriginMode"
        | b"nvnDeviceSetDepthMode"
        | b"nvnDeviceInstallDebugCallback" => return Owner::DeviceObject,
        b"nvnDeviceGetImageHandle"
        | b"nvnDeviceGetSeparateSamplerHandle"
        | b"nvnDeviceGetSeparateTextureHandle"
        | b"nvnDeviceGetTexelFetchHandle"
        | b"nvnDeviceGetTextureHandle" => return Owner::Sampler,
        _ => {}
    }
    if prefix(name, b"nvnCommandBufferBind")
        || prefix(name, b"nvnCommandBufferSet")
        || prefix(name, b"nvnCommandBufferGet")
        || prefix(name, b"nvnCommandBufferPush")
    {
        Owner::Recorder
    } else if prefix(name, b"nvnDevice") {
        Owner::Device
    } else if prefix(name, b"nvnWindow") {
        Owner::Window
    } else if prefix(name, b"nvnCommandBuffer") {
        Owner::NativeRecorder
    } else if prefix(name, b"nvnQueue") || prefix(name, b"nvnSync") || prefix(name, b"nvnEvent") {
        Owner::Command
    } else if prefix(name, b"nvnBlendState")
        || prefix(name, b"nvnChannelMaskState")
        || prefix(name, b"nvnColorState")
        || prefix(name, b"nvnDepthStencilState")
        || prefix(name, b"nvnMultisampleState")
        || prefix(name, b"nvnPolygonState")
        || prefix(name, b"nvnVertexAttribState")
        || prefix(name, b"nvnVertexStreamState")
    {
        Owner::StateObject
    } else if prefix(name, b"nvnMemoryPoolBuilder")
        || prefix(name, b"nvnBufferBuilder")
        || prefix(name, b"nvnTextureView")
        || prefix(name, b"nvnTextureBuilder")
    {
        Owner::ResourceAbi
    } else if prefix(name, b"nvnTexturePool") || prefix(name, b"nvnSamplerPool") {
        Owner::DescriptorPool
    } else if prefix(name, b"nvnTextureGet") {
        Owner::TextureObject
    } else if prefix(name, b"nvnMemoryPool")
        || prefix(name, b"nvnBuffer")
        || prefix(name, b"nvnTexture")
    {
        Owner::Resource
    } else if prefix(name, b"nvnProgram") {
        Owner::Shader
    } else if prefix(name, b"nvnSampler") {
        Owner::Sampler
    } else {
        Owner::Unsupported
    }
}

pub(super) const fn prefix(name: &[u8], start: &[u8]) -> bool {
    if start.len() > name.len() {
        return false;
    }
    let mut index = 0;
    while index < start.len() {
        if name[index] != start[index] {
            return false;
        }
        index += 1;
    }
    true
}

pub(super) const fn suffix(name: &[u8], end: &[u8]) -> bool {
    if end.len() > name.len() {
        return false;
    }
    let offset = name.len() - end.len();
    let mut index = 0;
    while index < end.len() {
        if name[offset + index] != end[index] {
            return false;
        }
        index += 1;
    }
    true
}

pub(super) const fn strip_prefix<'a>(name: &'a [u8], start: &[u8]) -> Option<&'a [u8]> {
    if prefix(name, start) {
        Some(name.split_at(start.len()).1)
    } else {
        None
    }
}
