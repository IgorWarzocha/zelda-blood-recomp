use vk::graphics::api as v;

pub(super) fn sampled_class(format: v::Format) -> u8 {
    match format {
        v::Format::S8_UINT
        | v::Format::R8_UINT
        | v::Format::R8G8_UINT
        | v::Format::R8G8B8A8_UINT
        | v::Format::R16_UINT
        | v::Format::R16G16_UINT
        | v::Format::R16G16B16A16_UINT
        | v::Format::R32_UINT
        | v::Format::R32G32_UINT
        | v::Format::R32G32B32A32_UINT
        | v::Format::A2B10G10R10_UINT_PACK32 => shader::TEX_SAMPLE_UINT,
        v::Format::R8_SINT
        | v::Format::R8G8_SINT
        | v::Format::R8G8B8A8_SINT
        | v::Format::R16_SINT
        | v::Format::R16G16_SINT
        | v::Format::R16G16B16A16_SINT
        | v::Format::R32_SINT
        | v::Format::R32G32_SINT
        | v::Format::R32G32B32A32_SINT
        | v::Format::A2B10G10R10_SINT_PACK32 => shader::TEX_SAMPLE_SINT,
        _ => 0,
    }
}
