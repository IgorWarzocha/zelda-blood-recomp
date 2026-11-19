//! Each generated native callback has one SDK owner, selected at compile time.
#[derive(Clone, Copy)]
pub(crate) enum Owner {
    Device,
    DeviceObject,
    Command,
    StateObject,
    Resource,
    Shader,
    Sampler,
    Window,
    Unsupported,
}

pub(crate) const fn owner(name: &str) -> Owner {
    let name = name.as_bytes();
    match name {
        b"nvnQueuePresentTexture" => return Owner::Window,
        b"nvnDeviceFinalizeCommandHandle" => return Owner::Command,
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
    if prefix(name, b"nvnDevice") {
        Owner::Device
    } else if prefix(name, b"nvnWindow") {
        Owner::Window
    } else if prefix(name, b"nvnCommandBuffer")
        || prefix(name, b"nvnQueue")
        || prefix(name, b"nvnSync")
        || prefix(name, b"nvnEvent")
    {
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
