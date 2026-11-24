//! Each generated native callback has one SDK owner, selected at compile time.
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
    Shader,
    Sampler,
    Window,
    Unsupported,
}

pub(crate) const fn owner(name: &str) -> Owner {
    let name = name.as_bytes();
    match name {
        b"nvnQueuePresentTexture" => return Owner::Window,
        b"nvnBufferInitialize" | b"nvnBufferFinalize" => return Owner::BufferObject,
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
        | b"nvnCommandBufferSetConservativeRasterDilate" => return Owner::Recorder,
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
    } else if prefix(name, b"nvnMemoryPool")
        || prefix(name, b"nvnBuffer")
        || prefix(name, b"nvnTexture")
        || prefix(name, b"nvnSamplerPool")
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

const fn prefix(name: &[u8], start: &[u8]) -> bool {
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
